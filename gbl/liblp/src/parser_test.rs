/*
 * Copyright (C) 2026 The Android Open Source Project
 *
 * Licensed under the Apache License, Version 2.0 (the "License");
 * you may not use this file except in compliance with the License.
 * You may obtain a copy of the License at
 *
 *      http://www.apache.org/licenses/LICENSE-2.0
 *
 * Unless required by applicable law or agreed to in writing, software
 * distributed under the License is distributed on an "AS IS" BASIS,
 * WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
 * See the License for the specific language governing permissions and
 * limitations under the License.
 */

//! Tests for parsing and verifying LP geometry and metadata.

use crate::{AvbHashOps, TEST_DATA_PATH};
use liblp::{
    block_device_partition_name, get_backup_metadata_offset, get_primary_metadata_offset,
    group_name, parse, parse_geometry, partition_name, LiblpError, LpMetadataBlockDevice,
    LpMetadataExtent, LpMetadataGeometry, LpMetadataPartition, LpMetadataPartitionGroup,
    LP_HEADER_FLAG_VIRTUAL_AB_DEVICE, LP_METADATA_GEOMETRY_MAGIC, LP_PARTITION_ATTR_READONLY,
    LP_PARTITION_ATTR_UPDATED, LP_PARTITION_RESERVED_BYTES, LP_SECTOR_SIZE, LP_TARGET_TYPE_LINEAR,
    SUPER_PARTITION_NAME,
};
use liblp_testutils::{build_geometry, fixed_name, make_super_prefix, serialize_slot, write_slot};
use std::fs;

#[test]
fn buffer_too_small_for_version() {
    let buffer = [0; LP_PARTITION_RESERVED_BYTES as usize - 1];
    let mut hasher = AvbHashOps::default();
    assert_eq!(
        parse(&buffer[..], 0, &mut hasher),
        Err(LiblpError::BufferTooSmall),
        "buffer smaller than reserved region must return BufferTooSmall"
    );
}

#[test]
fn parse_super_bin_and_helpers() {
    let buffer =
        fs::read(format!("{TEST_DATA_PATH}/super.bin")).expect("Failed to read testdata/super.bin");
    let mut hasher = AvbHashOps::default();
    let metadata = parse(&buffer, 0, &mut hasher).expect("super.bin should parse");

    let magic = metadata.geometry.magic;
    assert_eq!(magic, LP_METADATA_GEOMETRY_MAGIC, "geometry magic must match");
    assert!(!metadata.partitions.is_empty(), "super.bin should contain partitions");
    assert!(!metadata.block_devices.is_empty(), "super.bin should contain super block device");

    let super_bdev = metadata.super_block_device().unwrap();
    assert_eq!(
        block_device_partition_name(super_bdev).unwrap(),
        SUPER_PARTITION_NAME,
        "first block device must be super"
    );

    let sys_a = metadata.find_partition("system_a").expect("system_a must exist");
    assert_eq!(partition_name(sys_a).unwrap(), "system_a", "partition name helper mismatch");
    let sys_a_size = metadata.partition_size(sys_a).unwrap();
    assert!(sys_a_size > 0, "system_a in super.bin should have non-zero size");
    let grp = metadata.partition_group(sys_a).unwrap();
    assert!(!group_name(grp).unwrap().is_empty(), "group name must be non-empty");
}

#[test]
fn lookup_helpers_reject_out_of_range_references() {
    let buffer =
        fs::read(format!("{TEST_DATA_PATH}/super.bin")).expect("Failed to read testdata/super.bin");
    let mut hasher = AvbHashOps::default();
    let metadata = parse(&buffer, 0, &mut hasher).expect("super.bin should parse");
    assert_eq!(metadata.find_partition("no_such_partition"), None);

    // Entries pointing past the extent or group tables must not index out of bounds.
    let sys_a = metadata.find_partition("system_a").expect("system_a must exist");
    let bogus = LpMetadataPartition {
        first_extent_index: u32::MAX,
        num_extents: 1,
        group_index: u32::MAX,
        ..*sys_a
    };
    assert_eq!(metadata.partition_extents(&bogus), Err(LiblpError::InvalidTable));
    assert_eq!(metadata.partition_size(&bogus), Err(LiblpError::InvalidTable));
    assert_eq!(metadata.partition_group(&bogus), Err(LiblpError::InvalidTable));
}

#[test]
fn parse_uses_primary_metadata_when_backup_is_corrupt() {
    let mut buffer =
        fs::read(format!("{TEST_DATA_PATH}/super.bin")).expect("Failed to read testdata/super.bin");
    let mut hasher = AvbHashOps::default();
    let geometry = *parse_geometry(&buffer, &mut hasher).unwrap();

    // The backup metadata copy starts right after all primary slots. Corrupt its header so
    // that only the primary copy can satisfy the parse.
    let backup_offset = get_backup_metadata_offset(&geometry, 0).unwrap();
    buffer[backup_offset] ^= 0xff;

    let metadata = parse(&buffer, 0, &mut hasher)
        .expect("primary metadata must be used when the backup copy is corrupt");
    assert_eq!(partition_name(&metadata.partitions[0]).unwrap(), "system_a");
}

#[test]
fn parse_slot_falls_back_per_slot_on_super_bin() {
    let mut buffer =
        fs::read(format!("{TEST_DATA_PATH}/super.bin")).expect("Failed to read testdata/super.bin");
    let mut hasher = AvbHashOps::default();
    let geometry = *parse_geometry(&buffer, &mut hasher).unwrap();
    let slot_count = geometry.metadata_slot_count;
    assert!(slot_count >= 2, "super.bin is expected to carry A/B metadata slots");
    parse(&buffer, 1, &mut hasher).expect("slot 1 must parse");
    assert_eq!(
        parse(&buffer, slot_count, &mut hasher),
        Err(LiblpError::InvalidSlot),
        "out-of-range slot must return InvalidSlot"
    );

    // Corrupting primary slot 1 falls back to backup slot 1; corrupting both breaks slot 1
    // only, leaving slot 0 unaffected.
    buffer[get_primary_metadata_offset(&geometry, 1).unwrap()] ^= 0xff;
    parse(&buffer, 1, &mut hasher).expect("backup slot 1 must parse");
    buffer[get_backup_metadata_offset(&geometry, 1).unwrap()] ^= 0xff;
    assert_eq!(parse(&buffer, 1, &mut hasher), Err(LiblpError::InvalidMagic));
    parse(&buffer, 0, &mut hasher).expect("slot 0 must be independent of slot 1");
}

#[test]
fn parse_slot_selects_independent_ab_slots() {
    let mut hasher = AvbHashOps::default();
    let geom = build_geometry(&mut hasher, 8192, 2, 4096);
    let first_logical_sector = 256u64;
    let bdevs = [LpMetadataBlockDevice {
        first_logical_sector,
        alignment: 4096,
        alignment_offset: 0,
        size: 16 * 1024 * 1024,
        partition_name: fixed_name("super"),
        flags: 0,
    }];
    let groups =
        [LpMetadataPartitionGroup { name: fixed_name("default"), flags: 0, maximum_size: 0 }];
    let slot0_parts = [
        LpMetadataPartition {
            name: fixed_name("system_a"),
            attributes: LP_PARTITION_ATTR_READONLY,
            first_extent_index: 0,
            num_extents: 1,
            group_index: 0,
        },
        LpMetadataPartition {
            name: fixed_name("system_b"),
            attributes: LP_PARTITION_ATTR_READONLY,
            first_extent_index: 1,
            num_extents: 0,
            group_index: 0,
        },
    ];
    let slot0_exts = [LpMetadataExtent {
        num_sectors: 16,
        target_type: LP_TARGET_TYPE_LINEAR,
        target_data: first_logical_sector,
        target_source: 0,
    }];
    let slot1_parts = [
        LpMetadataPartition {
            name: fixed_name("system_a"),
            attributes: LP_PARTITION_ATTR_READONLY,
            first_extent_index: 0,
            num_extents: 1,
            group_index: 0,
        },
        LpMetadataPartition {
            name: fixed_name("system_b"),
            attributes: LP_PARTITION_ATTR_READONLY | LP_PARTITION_ATTR_UPDATED,
            first_extent_index: 1,
            num_extents: 1,
            group_index: 0,
        },
    ];
    let slot1_exts = [
        LpMetadataExtent {
            num_sectors: 16,
            target_type: LP_TARGET_TYPE_LINEAR,
            target_data: first_logical_sector,
            target_source: 0,
        },
        LpMetadataExtent {
            num_sectors: 32,
            target_type: LP_TARGET_TYPE_LINEAR,
            target_data: first_logical_sector + 16,
            target_source: 0,
        },
    ];

    let mut super_buf = make_super_prefix(&geom);
    write_slot(
        &mut super_buf,
        &geom,
        0,
        &serialize_slot(
            &mut hasher,
            LP_HEADER_FLAG_VIRTUAL_AB_DEVICE,
            &slot0_parts,
            &slot0_exts,
            &groups,
            &bdevs,
        ),
    );
    write_slot(
        &mut super_buf,
        &geom,
        1,
        &serialize_slot(
            &mut hasher,
            LP_HEADER_FLAG_VIRTUAL_AB_DEVICE,
            &slot1_parts,
            &slot1_exts,
            &groups,
            &bdevs,
        ),
    );

    // Corrupt primary slot 1 to exercise backup slot 1 recovery independently of slot 0.
    let p_slot1 = get_primary_metadata_offset(&geom, 1).unwrap();
    super_buf[p_slot1 + 4] ^= 0xff;

    let m0 = parse(&super_buf, 0, &mut hasher).expect("slot 0 must parse");
    assert_eq!(
        m0.partition_size(m0.find_partition("system_b").unwrap()).unwrap(),
        0,
        "slot 0 system_b should be 0 bytes"
    );
    let m1 = parse(&super_buf, 1, &mut hasher).expect("slot 1 backup must parse");
    assert_eq!(
        m1.partition_size(m1.find_partition("system_b").unwrap()).unwrap(),
        32 * u64::from(LP_SECTOR_SIZE),
        "slot 1 system_b should reflect OTA size"
    );
    assert_eq!(
        parse(&super_buf, 2, &mut hasher),
        Err(LiblpError::InvalidSlot),
        "out-of-range slot must return InvalidSlot"
    );
}

#[test]
fn metadata_offsets_reject_out_of_bounds_slot() {
    let mut hasher = AvbHashOps::default();
    let geom = build_geometry(&mut hasher, 65536, 2, 4096);
    let no_slots = LpMetadataGeometry { metadata_slot_count: 0, ..geom };
    for offset in [get_primary_metadata_offset, get_backup_metadata_offset] {
        assert!(offset(&geom, 0).is_ok());
        assert!(offset(&geom, 1).is_ok());
        assert_eq!(offset(&geom, 2), Err(LiblpError::InvalidSlot));
        assert_eq!(offset(&no_slots, 0), Err(LiblpError::InvalidSlot));
    }
    assert_eq!(get_primary_metadata_offset(&geom, 1), Ok(4096 + 2 * 4096 + 65536));
    assert_eq!(get_backup_metadata_offset(&geom, 0), Ok(4096 + 2 * 4096 + 2 * 65536));
}
