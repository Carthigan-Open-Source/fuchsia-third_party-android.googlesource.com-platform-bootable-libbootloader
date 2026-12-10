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
    block_device_partition_name, group_name, parse, parse_geometry, partition_name, LiblpError,
    LpMetadataPartition, LP_METADATA_GEOMETRY_MAGIC, LP_METADATA_GEOMETRY_SIZE,
    LP_PARTITION_RESERVED_BYTES, SUPER_PARTITION_NAME,
};
use std::fs;

#[test]
fn buffer_too_small_for_version() {
    let buffer = [0; LP_PARTITION_RESERVED_BYTES as usize - 1];
    let mut hasher = AvbHashOps::default();
    assert_eq!(
        parse(&buffer[..], &mut hasher),
        Err(LiblpError::BufferTooSmall),
        "buffer smaller than reserved region must return BufferTooSmall"
    );
}

#[test]
fn parse_super_bin_and_helpers() {
    let buffer =
        fs::read(format!("{TEST_DATA_PATH}/super.bin")).expect("Failed to read testdata/super.bin");
    let mut hasher = AvbHashOps::default();
    let metadata = parse(&buffer, &mut hasher).expect("super.bin should parse");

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
    let metadata = parse(&buffer, &mut hasher).expect("super.bin should parse");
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
    let (max_size, slot_count) = {
        let geometry = parse_geometry(&buffer, &mut hasher).unwrap();
        (geometry.metadata_max_size as usize, geometry.metadata_slot_count as usize)
    };

    // The backup metadata copy starts right after all primary slots. Corrupt its header so
    // that only the primary copy can satisfy the parse.
    let backup_offset = LP_PARTITION_RESERVED_BYTES as usize
        + 2 * LP_METADATA_GEOMETRY_SIZE as usize
        + max_size * slot_count;
    buffer[backup_offset] ^= 0xff;

    let metadata = parse(&buffer, &mut hasher)
        .expect("primary metadata must be used when the backup copy is corrupt");
    assert_eq!(partition_name(&metadata.partitions[0]).unwrap(), "system_a");
}
