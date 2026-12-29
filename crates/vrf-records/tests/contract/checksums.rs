#![forbid(unsafe_code)]

use crate::group;
use vrf_records::{enum_checksum, indexed_property_checksum, property_checksum};
use vrf_testkit::checksum as reference;

#[test]
fn const_and_dynamic_reflection_checksums_match_the_bitwise_encoder() {
    const PARENT: Option<u32> = property_checksum("Inventory", "TArray", 0);
    const CHILD: Option<u32> = enum_checksum("Inventory", "EItem", 42, 3);
    assert_eq!(
        PARENT,
        reference::property_checksum("Inventory", "TArray", 0)
    );
    assert_eq!(CHILD, reference::enum_checksum("Inventory", "EItem", 42, 3));
    for (name, ty) in [
        ("Item", "TArray"),
        ("Role", "TEnumAsByte<ENetRole>"),
        ("Type", "TSubclassOf<UObject> "),
        ("", "T"),
        ("n", ""),
        ("X\0Y", "bool"),
        ("Name", "i\u{3bb}32"),
    ] {
        for seed in [0, 1, 17, 0x9876_5432, u32::MAX] {
            assert_eq!(
                property_checksum(name, ty, seed),
                reference::property_checksum(name, ty, seed)
            );
            for index in [0, 1, 30, 256, 0xff00_ff00, u32::MAX] {
                assert_eq!(
                    indexed_property_checksum(name, ty, seed, index),
                    reference::indexed_property_checksum(name, ty, seed, index)
                );
            }
            for bits in [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 255] {
                assert_eq!(
                    enum_checksum(name, ty, seed, bits),
                    reference::enum_checksum(name, ty, seed, bits)
                );
            }
        }
    }
}

#[test]
fn adjacent_repeated_names_require_the_parent_seed_and_the_exact_child_type() {
    let parent = reference::property_checksum("Items", "TArray", 117).unwrap();
    for (ty, width) in [("uint8", Some(8)), ("TSubclassOf<UObject> ", None)] {
        let value = match width {
            Some(n) => reference::enum_checksum("Items", ty, parent, n).unwrap(),
            None => reference::property_checksum("Items", ty, parent).unwrap(),
        };
        let mut table = group(
            "S.Group",
            3,
            7,
            &[(3, "Items", parent), (4, "Items", value)],
        );
        assert_eq!(
            table.repeated_array_element(3, ty, width).unwrap().handle,
            4
        );
        for invalid in [0, 2, 4, u32::MAX] {
            assert!(table.repeated_array_element(invalid, ty, width).is_none());
        }
        for other in [None, Some(3), Some(8), Some(9)] {
            assert_eq!(
                table.repeated_array_element(3, ty, other).is_some(),
                other == width
            );
        }
        assert!(
            table
                .repeated_array_element(3, ty.trim_end(), Some(7))
                .is_none()
        );
        if width.is_none() {
            assert!(
                table
                    .repeated_array_element(3, ty.trim_end(), width)
                    .is_none()
            );
        }
        table.fields[4]
            .as_mut()
            .unwrap()
            .name
            .make_ascii_lowercase();
        assert!(table.repeated_array_element(3, ty, width).is_none());
        table.fields[3]
            .as_mut()
            .unwrap()
            .name
            .make_ascii_lowercase();
        assert!(table.repeated_array_element(3, ty, width).is_some());
        table.fields[3].as_mut().unwrap().compatible_checksum ^= 1;
        assert!(table.repeated_array_element(3, ty, width).is_none());
        table.fields[3].as_mut().unwrap().compatible_checksum = parent;
        table.fields[4].as_mut().unwrap().handle = 6;
        assert!(table.repeated_array_element(3, ty, width).is_none());
        table.fields[4] = None;
        assert!(table.repeated_array_element(3, ty, width).is_none());
    }
}
