#![forbid(unsafe_code)]

use super::support::{PLAYER, count, field, open, schema, subject, summary};
use vrf_engine::{MovementMode, ReplayEvent, ReplayReader, ReplayRecords, Routes};
use vrf_game::crosshair::{
    self, CrosshairColor as Color, CrosshairObserver, CrosshairSettings, Error,
    LineCrosshairSectionSettings as Lines, LineCrosshairSettings as Profile,
    SniperCrosshairSettings, WireLayout,
};
use vrf_records::{ActorRecord, FieldRecord, FieldValue};
use vrf_testkit::{
    BitBuf, BitWrite, Build, Replay,
    actor::{Actor, Spawn},
    frame::Frame,
    replication::{float, uint},
    schema::{Group, Guid, Snapshot},
};

const SWIFT: &str = "/Game/GameModes/_Development/Swiftplay_EndOfRoundCredits/Swiftplay_EoRCredits_PlayerState.Swiftplay_EoRCredits_PlayerState_C";

#[test]
fn measured_defaults_and_rgba_order() {
    let mut settings = CrosshairSettings::default();
    assert!(settings.is_unset());
    for line in [settings.primary, settings.ads, settings.focus_mode] {
        assert_eq!(line.color, Color::WHITE);
        assert_eq!(line.color_custom.to_rgba_hex(), "FFFFFFFF");
        assert_eq!(line.outline_color.to_rgba_hex(), "000000FF");
        assert_eq!(line.inner_lines, Lines::default());
        assert_eq!(line.outer_lines, Lines::default());
        assert!(!line.has_outline);
        assert_eq!(line.center_dot_opacity, 0.0);
    }
    assert_eq!(settings.sniper.center_dot_color, Color::WHITE);
    assert_eq!(settings.sniper.center_dot_color_custom, Color::WHITE);
    assert!(!settings.sniper.display_center_dot);
    assert_eq!(settings.to_share_code(), "0;P;c;0;h;0;f;0;s;0;0b;0;1b;0");
    let copy = settings.clone();
    settings.ads.color = Color {
        r: 3,
        g: 12,
        b: 161,
        a: 14,
    };
    assert_eq!(settings.ads.color.to_rgb_hex(), "030CA1");
    assert_eq!(settings.ads.color.to_rgba_hex(), "030CA10E");
    assert!(!settings.is_unset());
    assert!(copy.is_unset());
}

fn cross() -> Profile {
    Profile {
        color: Color {
            r: 0,
            ..Color::WHITE
        },
        fade_crosshair_with_firing_error: true,
        show_spectated_player_crosshair: true,
        inner_lines: Lines {
            line_thickness: 2.0,
            line_length: 4.0,
            line_offset: 2.0,
            opacity: 1.0,
            show_lines: true,
            ..Lines::default()
        },
        ..Profile::default()
    }
}

#[test]
fn share_code_uses_import_defaults_and_all_palette_entries() {
    let mut settings = CrosshairSettings {
        primary: cross(),
        ..CrosshairSettings::default()
    };
    assert_eq!(
        settings.to_share_code(),
        "0;P;c;5;h;0;0l;4;0o;2;0a;1;0f;0;1b;0"
    );
    for (i, [r, g, b]) in [
        [255, 255, 255],
        [0, 255, 0],
        [127, 255, 0],
        [223, 255, 0],
        [255, 255, 0],
        [0, 255, 255],
        [255, 0, 255],
        [255, 0, 0],
    ]
    .into_iter()
    .enumerate()
    {
        settings.primary.color = Color { r, g, b, a: 255 };
        assert!(settings.to_share_code().starts_with(&format!("0;P;c;{i};")));
    }
    settings.primary.color = Color {
        r: 12,
        g: 255,
        b: 0,
        a: 254,
    };
    assert!(
        settings
            .to_share_code()
            .starts_with("0;P;c;8;u;0CFF00FE;b;1;")
    );
    settings.primary.hide_crosshair = true;
    settings.primary.display_center_dot = true;
    let code = settings.to_share_code();
    assert!(code.ends_with(";0b;0;1b;0"));
    assert!(!code.contains(";d;1"));
}

#[test]
fn advanced_code_handles_custom_colors_independent_lengths_and_decimal_sliders() {
    let mut settings = CrosshairSettings {
        use_advanced_options: true,
        use_custom_crosshair_on_all_primary: true,
        primary: Profile {
            use_custom_color: true,
            color_custom: Color {
                r: 0,
                g: 1,
                b: 218,
                a: 255,
            },
            has_outline: true,
            outline_thickness: 2.0,
            outline_opacity: 0.5,
            display_center_dot: true,
            center_dot_size: 3.0,
            center_dot_opacity: 0.56789,
            fix_min_error_across_weapons: true,
            inner_lines: Lines {
                allow_vert_scaling: true,
                line_length_vertical: 1.0,
                show_movement_error: true,
                movement_error_scale: 2.1,
                show_shooting_error: true,
                firing_error_scale: 0.5554,
                ..cross().inner_lines
            },
            ..cross()
        },
        ads: cross(),
        sniper: SniperCrosshairSettings {
            use_custom_center_dot_color: true,
            center_dot_color_custom: Color::BLACK,
            display_center_dot: true,
            center_dot_size: 0.31,
            center_dot_opacity: 1.0,
            ..SniperCrosshairSettings::default()
        },
        ..CrosshairSettings::default()
    };
    let expected = concat!(
        "0;p;0;c;1;s;1;P;c;8;u;0001DAFF;b;1;t;2;d;1;z;3;a;0.568;m;1;",
        "0l;4;0v;1;0g;1;0o;2;0a;1;0m;1;0s;2.1;0e;0.555;1b;0;",
        "A;c;5;h;0;0l;4;0o;2;0a;1;0f;0;1b;0;S;c;8;t;000000FF;b;1;s;0.31;o;1"
    );
    assert_eq!(settings.to_share_code(), expected);
    settings.profile_name = "ignored;A;c;9".into();
    assert_eq!(settings.to_share_code(), expected);
    settings.use_primary_crosshair_for_ads = true;
    settings.sniper.display_center_dot = false;
    let code = settings.to_share_code();
    assert!(!code.contains(";A;"));
    assert!(code.ends_with(";S;d;0"));
    settings.primary.outer_lines = Lines {
        show_lines: true,
        opacity: f32::NAN,
        line_thickness: f32::INFINITY,
        line_length: 92.0,
        line_offset: 99.0,
        show_movement_error: true,
        movement_error_scale: -1.0,
        ..Lines::default()
    };
    assert!(
        settings
            .to_share_code()
            .contains(";1t;10;1l;10;1o;40;1a;0;1f;0;1s;0;")
    );
}

fn replay(build: Build, group: Group, writes: &[(u32, BitBuf)]) -> Vec<u8> {
    let (package, leaf) = group.path.rsplit_once('.').unwrap();
    let snapshot = Snapshot {
        guids: vec![
            Guid::new(3, 0, package),
            Guid::new(5, 3, format!("Default__{leaf}")),
        ],
        groups: vec![group],
    };
    let actor = Actor::new(build, 7, 30);
    let spawn = Spawn {
        archetype: 5,
        ..Spawn::default()
    };
    let frame = Frame::new(1.25)
        .schema(&snapshot)
        .bunch(actor.open(Some(spawn), &actor.properties(writes)))
        .encode();
    let mut input = Replay::new(build);
    input.data(0, 1250, &frame);
    input.finish()
}

#[test]
fn packet_reader_binds_shifted_sparse_exports_and_is_opt_in() {
    for (path, start) in [(PLAYER, 12), (PLAYER, 39), (SWIFT, 77)] {
        let group = Group::new(1, path, start + 162)
            .field(start - 1, "AFKDetectionComponent", 2_347_070_634)
            .field(start, "B", 379_198_054)
            .field(start + 2, "R", 4_158_355_514)
            .field(start + 18, "bDisplayCenterDot", 712_020_688)
            .field(start + 23, "LineThickness", 1_378_290_827)
            .field(start + 26, "LineOffset", 692_789_915)
            .field(start + 142, "G", 4_094_535_227)
            .field(start + 156, "bUseAdvancedOptions", 307_574_779)
            .field(start + 158, "ProfileName", 668_889_843);
        let mut name = BitBuf::new();
        name.fstring("sample ; private");
        let fields = [
            (start, uint(0, 8)),
            (start + 2, uint(0, 8)),
            (start + 18, uint(1, 1)),
            (start + 23, float(3.0)),
            (start + 26, float(1.0)),
            (start + 142, uint(0, 8)),
            (start + 156, uint(1, 1)),
            (start + 158, name),
        ];
        let bytes = replay(Build::V1311, group, &fields);
        let history = crosshair::read(&bytes).unwrap().value;
        assert_eq!(history.updates.len(), 1);
        let u = &history.updates[0];
        assert_eq!(
            (u.time_ms, u.packet_index, u.player_state_net_guid),
            (1250, 0, 30)
        );
        assert_eq!(u.player_slot, 0);
        assert!(u.subject.is_none());
        assert_eq!(u.wire_layout, WireLayout::Current);
        assert_eq!(u.unmatched_leaf_count, 0);
        assert!(!u.is_partial);
        let s = &u.settings;
        assert_eq!(s.primary.color.to_rgba_hex(), "00FF00FF");
        assert_eq!(s.sniper.center_dot_color.to_rgba_hex(), "FF00FFFF");
        assert_eq!(s.primary.inner_lines.line_thickness, 3.0);
        assert_eq!(s.primary.inner_lines.line_offset, 1.0);
        assert!(s.primary.display_center_dot && s.use_advanced_options);
        assert_eq!(s.profile_name, "sample ; private");
        assert_eq!(&history.final_settings[&30], s);
        assert!(!history.to_redacted_json().contains("private"));
        assert!(!format!("{history:?}").contains("private"));
        let mut observer = CrosshairObserver::new();
        assert_eq!(observer.requirements().movement(), MovementMode::Counts);
        assert_eq!(observer.requirements().routes(), Routes::NONE);
        let mut n = 0;
        let summary = ReplayReader::default()
            .read(&bytes, &mut |event: ReplayEvent<'_>| {
                n += observer.observe(&event)?.len();
                Ok::<_, Error>(())
            })
            .unwrap();
        assert_eq!(n, 1);
        assert_eq!(observer.finish(&summary).unwrap(), history);
        assert_eq!(
            vrf_game::stream(&bytes, &mut |_| Err(())).unwrap().emitted,
            0
        );
        let game = vrf_game::read(&bytes).unwrap();
        assert!(
            !game
                .value
                .to_json(&game.summary)
                .unwrap()
                .contains("crosshair")
        );
    }
}

#[test]
fn all_profiles_keep_their_own_offsets_on_each_wire_order() {
    // Fill even the leaves that a sparse replay usually omits. Each channel
    // carries its handle, so swaps between identical names remain visible.
    let color_at = |handle: u32| Color {
        b: handle as u8,
        g: (handle + 1) as u8,
        r: (handle + 2) as u8,
        a: (handle + 3) as u8,
    };
    for (build, layout, start, stride, line) in [
        (Build::V1106, WireLayout::Touch, 36, 52, 28),
        (Build::V1208, WireLayout::Legacy, 39, 47, 23),
        (Build::V1311, WireLayout::Current, 39, 47, 23),
        // A branch label alone must never select an ordering.
        (Build::V1311, WireLayout::Legacy, 60, 47, 23),
    ] {
        let end = start + 3 * stride + 18;
        assert_eq!(layout.leaf_count() as u32, end - start);
        let mut group =
            Group::new(1, PLAYER, end + 1).field(end, "SpawnedCharacter", 1_413_303_948);
        let mut fields = vec![];
        let mut add = |handle, name, value| {
            group.fields.insert(
                handle,
                vrf_testkit::schema::ExportField::new(handle, name, 0),
            );
            fields.push((handle, value));
        };
        for index in 0..3 {
            let profile = start + index * stride;
            for base in [0, 4, 11] {
                for (i, channel) in ["B", "G", "R", "A"].into_iter().enumerate() {
                    let handle = profile + base + i as u32;
                    add(handle, channel, uint(handle.into(), 8));
                }
            }
            add(profile + 8, "bUseCustomColor", vec![true]);
            add(profile + 9, "bHasOutline", vec![true]);
            add(profile + 10, "OutlineThickness", float(1.0));
            add(profile + 15, "OutlineOpacity", float(0.25));
            add(profile + 16, "CenterDotSize", float(2.0));
            add(profile + 17, "CenterDotOpacity", float(0.75));
            add(profile + 18, "bDisplayCenterDot", vec![true]);
            add(profile + 19, "bFadeCrosshairWithFiringError", vec![true]);
            add(profile + 20, "bShowSpectatedPlayerCrosshair", vec![true]);
            add(profile + 21, "bHideCrosshair", vec![true]);
            if layout == WireLayout::Touch {
                add(profile + 22, "bTouchCrosshairHighlightEnabled", vec![true]);
                add(profile + 23, "B", uint(3, 8));
                add(profile + 24, "G", uint(2, 8));
                add(profile + 25, "R", uint(1, 8));
                add(profile + 26, "A", uint(4, 8));
            }
            add(profile + line - 1, "bFixMinErrorAcrossWeapons", vec![true]);
            for outer in 0..=1 {
                let pos = profile + line + 12 * outer;
                let swapped = u32::from(layout != WireLayout::Current);
                let n = (index * 2 + outer + 1) as f32;
                add(pos, "LineThickness", float(n + 1.0));
                add(pos + 1, "LineLength", float(n + 2.0));
                add(pos + 2, "LineLengthVertical", float(n + 3.0));
                add(pos + 3 + swapped, "LineOffset", float(n));
                add(pos + 4 - swapped, "bAllowVertScaling", vec![true]);
                add(pos + 5, "bShowMovementError", vec![true]);
                add(pos + 6, "bShowShootingError", vec![true]);
                add(pos + 7, "bShowMinError", vec![true]);
                add(pos + 8, "Opacity", float(n / 8.0));
                add(pos + 9, "bShowLines", vec![true]);
                add(pos + 10, "FiringErrorScale", float(n / 4.0));
                add(pos + 11, "MovementErrorScale", float(n / 2.0));
            }
        }
        let sniper = start + 3 * stride;
        for (i, channel) in ["B", "G", "R", "A"].into_iter().cycle().take(8).enumerate() {
            let handle = sniper + i as u32;
            add(handle, channel, uint(handle.into(), 8));
        }
        let dot = sniper + 8;
        let shift = u32::from(layout != WireLayout::Current);
        add(dot + 3 - shift * 3, "bUseCustomCenterDotColor", vec![true]);
        add(dot + shift, "CenterDotSize", float(0.31));
        add(dot + 1 + shift, "CenterDotOpacity", float(1.0));
        add(dot + 2 + shift, "bDisplayCenterDot", vec![true]);
        add(end - 6, "bUsePrimaryCrosshairForADS", vec![true]);
        add(end - 5, "bUsePrimaryCrosshairForFocusMode", vec![true]);
        add(end - 4, "bUseCustomCrosshairOnAllPrimary", vec![true]);
        add(end - 3, "bUseAdvancedOptions", vec![true]);
        add(end - 2, "bScaleToResolution", vec![true]);
        let mut name = BitBuf::new();
        name.fstring_utf16("wide \u{1f7e2}");
        add(end - 1, "ProfileName", name);
        fields.sort_by_key(|(handle, _)| *handle);
        assert!(fields.iter().map(|(handle, _)| *handle).eq(start..end));
        let bytes = replay(build, group, &fields);
        let h = crosshair::read(&bytes).unwrap().value;
        let [u] = h.updates.as_slice() else {
            panic!("one update expected")
        };
        assert_eq!(u.wire_layout, layout);
        assert!(!u.is_partial);
        let s = &u.settings;
        for (i, p) in [s.primary, s.ads, s.focus_mode].into_iter().enumerate() {
            let profile = start + i as u32 * stride;
            assert_eq!(p.color, color_at(profile));
            assert_eq!(p.color_custom, color_at(profile + 4));
            assert_eq!(p.outline_color, color_at(profile + 11));
            assert!(p.use_custom_color && p.has_outline && p.display_center_dot);
            assert!(p.fade_crosshair_with_firing_error && p.show_spectated_player_crosshair);
            assert!(p.hide_crosshair);
            assert_eq!(p.outline_thickness, 1.0);
            assert_eq!(p.outline_opacity, 0.25);
            assert_eq!(p.center_dot_size, 2.0);
            assert_eq!(p.center_dot_opacity, 0.75);
            assert!(p.fix_min_error_across_weapons);
            if layout == WireLayout::Touch {
                assert!(p.touch_crosshair_highlight_enabled);
                assert_eq!(p.touch_crosshair_highlight_color.to_rgba_hex(), "01020304");
            }
            for (j, lines) in [p.inner_lines, p.outer_lines].into_iter().enumerate() {
                let n = (2 * i + j + 1) as f32;
                assert!(lines.allow_vert_scaling && lines.show_lines && lines.show_min_error);
                assert!(lines.show_movement_error && lines.show_shooting_error);
                assert_eq!(lines.line_offset, n);
                assert_eq!(lines.line_thickness, n + 1.0);
                assert_eq!(lines.line_length, n + 2.0);
                assert_eq!(lines.line_length_vertical, n + 3.0);
                assert_eq!(lines.opacity, n / 8.0);
                assert_eq!(lines.firing_error_scale, n / 4.0);
                assert_eq!(lines.movement_error_scale, n / 2.0);
            }
        }
        assert_eq!(s.sniper.center_dot_color, color_at(sniper));
        assert_eq!(s.sniper.center_dot_color_custom, color_at(sniper + 4));
        assert_eq!(s.sniper.center_dot_size, 0.31);
        assert_eq!(s.sniper.center_dot_opacity, 1.0);
        assert!(s.sniper.use_custom_center_dot_color && s.sniper.display_center_dot);
        assert!(s.use_primary_crosshair_for_ads && s.use_primary_crosshair_for_focus_mode);
        assert!(s.use_custom_crosshair_on_all_primary && s.scale_to_resolution);
        assert!(s.use_advanced_options);
        assert_eq!(s.profile_name, "wide \u{1f7e2}");
        assert!(!h.to_redacted_json().contains("wide"));
    }
}

fn sparse() -> Group {
    Group::new(1, PLAYER, 215)
        .field(23, "Subject", 739_601_100)
        .field(38, "AFKDetectionComponent", 2_347_070_634)
        .field(39, "B", 379_198_054)
        .field(57, "bDisplayCenterDot", 712_020_688)
        .field(62, "LineThickness", 1_378_290_827)
        .field(63, "LineLength", 1_311_195_746)
        .field(197, "ProfileName", 668_889_843)
}

fn write(guid: u32, handle: u32, bits: BitBuf) -> FieldRecord {
    let entry = &sparse().fields[&handle];
    let vrf_testkit::schema::Name::Text(name, _) = &entry.name else {
        unreachable!()
    };
    let mut row = field(guid, PLAYER, handle, name, entry.checksum);
    let (bytes, len) = bits.finish();
    row.raw_bits = Some(bytes.into());
    row.bit_count = len;
    row
}

#[derive(Default)]
struct State {
    observer: CrosshairObserver,
    report: Option<vrf_engine::ReplaySummary>,
}

impl State {
    fn packet(&mut self, group: Group, mut actors: Vec<ActorRecord>, mut fields: Vec<FieldRecord>) {
        let report = self.report.get_or_insert_with(|| {
            let report = summary(Routes::NONE);
            self.observer
                .observe(&ReplayEvent::Metadata(&report.metadata))
                .unwrap();
            report
        });
        for row in &mut fields {
            row.packet_id = report.packets;
        }
        for row in &mut actors {
            row.packet_id = report.packets;
        }
        let registry = schema(&Snapshot {
            groups: vec![group],
            guids: vec![],
        });
        let rows = ReplayRecords {
            actors: &actors,
            fields: &fields,
            schema: registry.packet_schema(),
            ..ReplayRecords::default()
        };
        self.observer.observe(&ReplayEvent::Records(rows)).unwrap();
        count(report, &fields, &actors, &[]);
    }

    fn finish(self) -> crosshair::CrosshairHistory {
        self.observer.finish(&self.report.unwrap()).unwrap()
    }
}

#[test]
fn independent_sparse_edits_preserve_snapshots_and_sticky_partial_flags() {
    let mut state = State::default();
    let changed = sparse().field(63, "Other", 9);
    let account = subject(30, 'a');
    let mut name = BitBuf::new();
    name.fstring("local/example;private");
    state.packet(
        changed,
        vec![open(30, PLAYER), open(32, PLAYER)],
        vec![
            account.clone(),
            write(30, 57, vec![true]),
            write(30, 62, float(3.0)),
            write(30, 63, float(13.0)),
            write(30, 197, name),
        ],
    );
    state.packet(
        sparse(),
        vec![],
        vec![
            write(32, 57, vec![true]),
            write(30, 62, float(5.0)),
            write(30, 62, float(7.0)),
        ],
    );
    state.packet(sparse(), vec![], vec![write(30, 57, vec![false])]);
    let history = state.finish();
    let u = &history.updates;
    assert_eq!(u.len(), 5);
    assert_eq!(u[0].settings.primary.inner_lines.line_thickness, 3.0);
    assert_eq!(u[0].settings.primary.inner_lines.line_length, 0.0);
    assert_eq!(u[1].player_slot, 1);
    assert_eq!(u[1].settings.primary.inner_lines.line_thickness, 0.0);
    assert!(u[1].subject.is_none() && !u[1].is_partial);
    assert_eq!(u[2].settings.primary.inner_lines.line_thickness, 5.0);
    assert_eq!(u[3].settings.primary.inner_lines.line_thickness, 7.0);
    assert_eq!(u[2].packet_index, u[3].packet_index);
    assert!(u[3].settings.primary.display_center_dot);
    assert!(!u[4].settings.primary.display_center_dot);
    for update in [&u[0], &u[2], &u[3], &u[4]] {
        assert!(update.is_partial);
        assert_eq!(update.unmatched_leaf_count, 1);
        assert_eq!(update.player_slot, 0);
        assert_eq!(
            update.subject.as_ref().unwrap().as_str(),
            account.value_str().unwrap()
        );
    }
    assert_eq!(history.final_settings.len(), 2);
    assert_eq!(history.final_settings[&30], u[4].settings);
    let json = history.to_redacted_json();
    assert!(json.is_ascii() && json.ends_with('\n'));
    for secret in [
        account.value_str().unwrap(),
        "local",
        "example",
        "private",
        "profile_name",
        "subject",
        "net_guid",
    ] {
        assert!(!json.contains(secret));
    }
    assert!(json.contains(r#""player_slot":0,"last_update_index":4"#));
    assert!(json.contains(&u[0].settings.to_share_code()));
}

#[test]
fn incomplete_sparse_tables_and_wrong_receivers_are_ignored() {
    let mut no_anchor = sparse();
    no_anchor.fields.remove(&38);
    no_anchor.fields.remove(&197);
    let mut few = sparse();
    few.fields.remove(&57);
    few.fields.remove(&197);
    let mut decoy = sparse();
    decoy.path = "/Game/Other/PlayerState.PlayerState_C".into();
    for group in [few, no_anchor, decoy] {
        let bytes = replay(Build::V1311, group, &[(62, float(2.0))]);
        assert!(crosshair::read(&bytes).unwrap().value.updates.is_empty());
    }
    let mut state = State::default();
    let valid = write(30, 62, float(3.0));
    state.packet(
        sparse(),
        vec![open(30, PLAYER), open(32, "other")],
        vec![
            FieldRecord {
                object_net_guid: Some(0),
                ..valid.clone()
            },
            FieldRecord {
                channel_index: 7,
                ..valid.clone()
            },
            FieldRecord {
                group_path: SWIFT.into(),
                ..valid
            },
            write(32, 62, float(2.0)),
            write(36, 62, float(1.0)),
            subject(30, 'a'),
        ],
    );
    assert!(state.finish().updates.is_empty());
}

#[test]
fn malformed_windows_never_override_a_good_value() {
    let base = write(30, 62, float(6.0));
    let mut trailing = BitBuf::new();
    trailing.fstring("bad").u8(0);
    let mut missing_nul = BitBuf::new();
    missing_nul.i32(1).u8(b'x');
    let mut embedded_nul = BitBuf::new();
    embedded_nul.fstring("x\0y");
    for bad in [
        FieldRecord {
            field_name: Some("LineLength".into()),
            ..base.clone()
        },
        FieldRecord {
            compatible_checksum: None,
            ..base.clone()
        },
        FieldRecord {
            compatible_checksum: Some(9),
            ..base.clone()
        },
        FieldRecord {
            value: FieldValue::F64(3.0),
            ..base.clone()
        },
        FieldRecord {
            value: FieldValue::I64(6),
            ..base.clone()
        },
        FieldRecord {
            raw_bits: None,
            ..base.clone()
        },
        FieldRecord {
            raw_bits: Some(vec![1, 2, 3].into()),
            ..base.clone()
        },
        FieldRecord {
            bit_count: 31,
            ..base.clone()
        },
        FieldRecord {
            raw_bits: Some(vec![3].into()),
            ..write(30, 57, vec![true])
        },
        write(30, 62, float(f32::NAN)),
        write(30, 62, float(f32::INFINITY)),
        write(30, 39, uint(10, 7)),
        write(30, 197, trailing),
        write(30, 197, missing_nul),
        write(30, 197, embedded_nul),
    ] {
        let mut state = State::default();
        state.packet(
            sparse(),
            vec![open(30, PLAYER)],
            vec![write(30, 62, float(2.0))],
        );
        state.packet(sparse(), vec![], vec![bad]);
        state.packet(sparse(), vec![], vec![write(30, 63, float(4.0))]);
        let h = state.finish();
        let [first, last] = h.updates.as_slice() else {
            panic!("only valid writes emit")
        };
        assert!(!first.is_partial);
        assert!(last.is_partial);
        assert_eq!(last.unmatched_leaf_count, 0);
        assert_eq!(last.settings.primary.inner_lines.line_thickness, 2.0);
        assert_eq!(last.settings.primary.inner_lines.line_length, 4.0);
        assert!(last.settings.profile_name.is_empty());
    }
}

#[test]
fn checksum_distinguishes_repeated_names_and_holes_are_not_mismatches() {
    let mut state = State::default();
    // The outer thickness checksum at the inner offset is wrong even when
    // both the row and the live declaration claim the same spelling.
    let mixed = sparse().field(62, "LineThickness", 2_829_172_674);
    let bad = FieldRecord {
        compatible_checksum: Some(2_829_172_674),
        ..write(30, 62, float(4.0))
    };
    state.packet(
        mixed,
        vec![open(30, PLAYER)],
        vec![bad, write(30, 63, float(2.0))],
    );
    let changed = sparse().field(40, "Unknown", 1).field(41, "Future", 2);
    state.packet(changed, vec![], vec![write(30, 62, float(2.0))]);
    state.packet(sparse(), vec![], vec![write(30, 62, float(3.0))]);
    let h = state.finish();
    let [update, more, clean] = h.updates.as_slice() else {
        panic!("expected three writes")
    };
    assert!(update.is_partial);
    assert_eq!(update.unmatched_leaf_count, 1);
    assert_eq!(update.settings.primary.inner_lines.line_thickness, 0.0);
    assert_eq!(update.settings.primary.inner_lines.line_length, 2.0);
    assert_eq!(more.unmatched_leaf_count, 2);
    assert_eq!(clean.unmatched_leaf_count, 2);
    assert!(more.is_partial && clean.is_partial);
}

#[test]
fn dormancy_retains_a_profile_and_close_starts_a_new_lifetime() {
    let mut state = State::default();
    let a = open(30, PLAYER);
    let b = ActorRecord {
        channel_index: 9,
        ..a.clone()
    };
    state.packet(
        sparse(),
        vec![a.clone()],
        vec![subject(30, 'b'), write(30, 62, float(2.0))],
    );
    state.packet(
        sparse(),
        vec![ActorRecord {
            event: "dormant",
            ..a.clone()
        }],
        vec![],
    );
    state.packet(sparse(), vec![], vec![write(30, 62, float(4.0))]);
    state.packet(
        sparse(),
        vec![b.clone()],
        vec![FieldRecord {
            channel_index: 9,
            ..write(30, 57, vec![true])
        }],
    );
    state.packet(
        sparse(),
        vec![ActorRecord {
            event: "close",
            ..b
        }],
        vec![],
    );
    state.packet(sparse(), vec![a], vec![write(30, 63, float(5.0))]);
    let h = state.finish();
    let [first, resumed, new] = h.updates.as_slice() else {
        panic!("expected three writes")
    };
    assert_eq!(first.player_slot, resumed.player_slot);
    assert_eq!(resumed.settings.primary.inner_lines.line_thickness, 2.0);
    assert!(resumed.subject.is_some() && resumed.settings.primary.display_center_dot);
    assert_ne!(resumed.player_slot, new.player_slot);
    assert!(new.subject.is_none() && !new.settings.primary.display_center_dot);
    assert_eq!(new.settings.primary.inner_lines.line_thickness, 0.0);
    assert_eq!(new.settings.primary.inner_lines.line_length, 5.0);
    assert_eq!(h.final_settings[&30], new.settings);
}

#[test]
fn same_packet_reopen_obeys_retirement_and_admits_the_last_write() {
    for event in ["dormant", "close"] {
        let mut state = State::default();
        let old = open(30, PLAYER);
        let new = ActorRecord {
            channel_index: 9,
            ..old.clone()
        };
        state.packet(
            sparse(),
            vec![old.clone()],
            vec![subject(30, 'a'), write(30, 62, float(3.0))],
        );
        state.packet(
            sparse(),
            vec![ActorRecord { event, ..old }, new.clone()],
            vec![
                write(30, 62, float(5.0)),
                FieldRecord {
                    channel_index: 9,
                    ..write(30, 63, float(2.0))
                },
            ],
        );
        let dot = FieldRecord {
            channel_index: 9,
            ..write(30, 57, vec![true])
        };
        state.packet(
            sparse(),
            vec![ActorRecord {
                event: "close",
                ..new
            }],
            vec![dot.clone()],
        );
        state.packet(sparse(), vec![], vec![dot]);
        let history = state.finish();
        let [initial, reopened, last] = history.updates.as_slice() else {
            panic!("only the active channel can write");
        };
        let retained = event == "dormant";
        assert_eq!(initial.player_slot == reopened.player_slot, retained);
        assert_eq!(reopened.subject.is_some(), retained);
        assert_eq!(reopened.player_slot, last.player_slot);
        assert_eq!(last.settings.primary.inner_lines.line_length, 2.0);
        assert_eq!(
            last.settings.primary.inner_lines.line_thickness,
            if retained { 3.0 } else { 0.0 }
        );
        assert!(last.settings.primary.display_center_dot);
    }
}

#[test]
fn checkpoint_rows_never_seed_the_main_history() {
    use vrf_engine::CheckpointEvent;

    let (main, saved) = super::support::checkpoint_frame(Routes::NONE, 1.0);
    let registry = schema(&Snapshot {
        groups: vec![sparse()],
        guids: vec![],
    });
    let checkpoint = &saved.metadata;
    let mut observer = CrosshairObserver::new();
    observer
        .observe(&ReplayEvent::Metadata(&main.metadata))
        .unwrap();
    for event in [
        CheckpointEvent::Metadata(checkpoint),
        CheckpointEvent::Records {
            checkpoint,
            records: ReplayRecords {
                actors: &[open(30, PLAYER)],
                fields: &[write(30, 62, float(5.0))],
                schema: registry.packet_schema(),
                ..Default::default()
            },
            blocks: &[],
        },
        CheckpointEvent::Summary(&saved),
    ] {
        assert!(
            observer
                .observe(&ReplayEvent::Checkpoint(event))
                .unwrap()
                .is_empty()
        );
    }
    let history = observer.finish(&main).unwrap();
    assert_eq!(
        history.to_redacted_json(),
        "{\"updates\":[],\"players\":[]}\n"
    );
}

#[test]
fn observer_rejects_missing_duplicated_and_mixed_packets() {
    let initial = summary(Routes::NONE);
    let metadata = ReplayEvent::Metadata(&initial.metadata);
    let rows = ReplayEvent::Records(ReplayRecords::default());
    let mut invalid = CrosshairObserver::default();
    assert_eq!(invalid.observe(&rows), Err(Error::Incomplete));
    assert_eq!(invalid.observe(&metadata), Err(Error::Incomplete));
    assert_eq!(invalid.finish(&initial), Err(Error::Incomplete));
    for mixed in [true, false] {
        let mut observer = CrosshairObserver::default();
        observer.observe(&metadata).unwrap();
        let fields = [
            write(30, 62, float(1.0)),
            FieldRecord {
                packet_id: u32::from(mixed),
                ..write(30, 63, float(2.0))
            },
        ];
        let rows = ReplayEvent::Records(ReplayRecords {
            fields: &fields,
            ..Default::default()
        });
        if !mixed {
            observer.observe(&rows).unwrap();
        }
        assert_eq!(observer.observe(&rows), Err(Error::Incomplete));
        assert_eq!(observer.finish(&initial), Err(Error::Incomplete));
    }
    for fault in 0..4 {
        let mut observer = CrosshairObserver::default();
        observer.observe(&metadata).unwrap();
        let mut report = initial.clone();
        match fault {
            0 => report.actor_rows = 1,
            1 => report.field_rows = 1,
            2 => report.metadata.header.replay_version.branch.clear(),
            _ => report.non_finite_frame_times = 1,
        }
        assert_eq!(
            observer.finish(&report),
            Err(if fault == 3 {
                Error::Clock
            } else {
                Error::Incomplete
            })
        );
    }
}
