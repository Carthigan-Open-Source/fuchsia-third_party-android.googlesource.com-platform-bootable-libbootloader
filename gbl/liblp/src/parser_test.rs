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
    parse, parse_geometry, LiblpError, LP_METADATA_GEOMETRY_MAGIC, LP_METADATA_GEOMETRY_SIZE,
    LP_PARTITION_RESERVED_BYTES,
};
use std::ffi::{CStr, FromBytesUntilNulError};
use std::fs;
use zerocopy::transmute_ref;

fn to_cstr(name: &[i8]) -> Result<&CStr, FromBytesUntilNulError> {
    CStr::from_bytes_until_nul(transmute_ref!(name))
}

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
fn parse_super_bin() {
    let buffer =
        fs::read(format!("{TEST_DATA_PATH}/super.bin")).expect("Failed to read testdata/super.bin");
    let mut hasher = AvbHashOps::default();
    let metadata = parse(&buffer, &mut hasher).expect("super.bin should parse");

    let magic = metadata.geometry.magic;
    assert_eq!(magic, LP_METADATA_GEOMETRY_MAGIC, "geometry magic must match");
    assert!(!metadata.partitions.is_empty(), "super.bin should contain partitions");
    let partition_name = to_cstr(&metadata.partitions[0].name).unwrap().to_str().unwrap();
    assert_eq!(partition_name, "system_a");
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
    let partition_name = to_cstr(&metadata.partitions[0].name).unwrap().to_str().unwrap();
    assert_eq!(partition_name, "system_a");
}
