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

//! Tests for `MetadataBuilder` construction, round trips, and partition add/remove.

use crate::AvbHashOps;
use liblp::{
    parse_metadata, LiblpError, LpMetadataBlockDevice, LpMetadataExtent, LpMetadataGeometry,
    LpMetadataPartition, LpMetadataPartitionGroup, MetadataBuilder, LP_BLOCK_DEVICE_SLOT_SUFFIXED,
    LP_MAX_NAME_LEN, LP_PARTITION_ATTR_READONLY, LP_SECTOR_SIZE, LP_TARGET_TYPE_LINEAR,
    LP_TARGET_TYPE_ZERO, SUPER_PARTITION_NAME,
};
use liblp_testutils::{build_geometry, fixed_name, serialize_slot};

/// One-partition metadata used by the import and export tests.
struct BuilderFixture {
    geom: LpMetadataGeometry,
    bdevs: [LpMetadataBlockDevice; 1],
    groups: [LpMetadataPartitionGroup; 1],
    part: LpMetadataPartition,
}

impl BuilderFixture {
    fn new() -> Self {
        Self {
            geom: build_geometry(&mut AvbHashOps::default(), 65536, 2, 4096),
            bdevs: [LpMetadataBlockDevice {
                first_logical_sector: 2048,
                alignment: 4096,
                alignment_offset: 0,
                size: 16 * 1024 * 1024,
                partition_name: fixed_name(SUPER_PARTITION_NAME),
                flags: 0,
            }],
            groups: [LpMetadataPartitionGroup {
                name: fixed_name("main"),
                flags: 1,
                maximum_size: 1024 * 1024,
            }],
            part: LpMetadataPartition {
                name: fixed_name("system_a"),
                attributes: LP_PARTITION_ATTR_READONLY,
                first_extent_index: 0,
                num_extents: 1,
                group_index: 0,
            },
        }
    }

    /// Serializes the given tables and imports them into a [`MetadataBuilder`].
    fn import(
        &self,
        parts: &[LpMetadataPartition],
        exts: &[LpMetadataExtent],
        groups: &[LpMetadataPartitionGroup],
        bdevs: &[LpMetadataBlockDevice],
    ) -> Result<MetadataBuilder, LiblpError> {
        let mut hasher = AvbHashOps::default();
        let raw = serialize_slot(&mut hasher, 0, parts, exts, groups, bdevs);
        let parsed = parse_metadata(&self.geom, &raw, &mut hasher).unwrap();
        MetadataBuilder::from_metadata(&parsed)
    }

    /// Imports the fixture partition with extents `exts`.
    fn import_extents(&self, exts: &[LpMetadataExtent]) -> Result<MetadataBuilder, LiblpError> {
        let num_extents = exts.len() as u32;
        self.import(
            &[LpMetadataPartition { num_extents, ..self.part }],
            exts,
            &self.groups,
            &self.bdevs,
        )
    }

    /// Imports the fixture partition (one 8-sector extent) on block devices `bdevs`.
    fn import_bdevs(&self, bdevs: &[LpMetadataBlockDevice]) -> Result<MetadataBuilder, LiblpError> {
        self.import(&[self.part], &[linear(2048, 8)], &self.groups, bdevs)
    }
}

fn linear(target_data: u64, num_sectors: u64) -> LpMetadataExtent {
    LpMetadataExtent {
        num_sectors,
        target_type: LP_TARGET_TYPE_LINEAR,
        target_data,
        target_source: 0,
    }
}

#[test]
fn round_trip_coalesces_extents_and_normalizes_zero() {
    let f = BuilderFixture::new();
    // Adjacent linear extents coalesce, 0-sector extents are ignored, and ZERO extents normalize
    // `target_data` and `target_source` to 0 on export.
    let exts = [
        linear(2048, 8),
        linear(0, 0),
        linear(2056, 8),
        LpMetadataExtent {
            num_sectors: 8,
            target_type: LP_TARGET_TYPE_ZERO,
            target_data: 1234,
            target_source: 7,
        },
    ];
    let builder = f.import_extents(&exts).unwrap();
    let mut hasher = AvbHashOps::default();
    let mut out = vec![0u8; f.geom.metadata_max_size as usize];
    let written = builder.export(&mut hasher, &mut out).unwrap();

    let reparsed = parse_metadata(&f.geom, &out[..written], &mut hasher).unwrap();
    let sys = reparsed.find_partition("system_a").unwrap();
    assert_eq!(reparsed.partition_size(sys).unwrap(), 24 * LP_SECTOR_SIZE as u64);
    let sys_exts = reparsed.partition_extents(sys).unwrap();
    assert_eq!(sys_exts.len(), 2);
    assert_eq!({ sys_exts[1].target_type }, LP_TARGET_TYPE_ZERO);
    assert_eq!({ sys_exts[1].target_data }, 0, "ZERO extent target_data must normalize to 0");
    assert_eq!({ sys_exts[1].target_source }, 0, "ZERO extent target_source must normalize to 0");
    assert_eq!({ reparsed.groups[0].flags }, 0, "serializer must clear group.flags");
}

#[test]
fn from_metadata_rejects_unknown_target_type() {
    let f = BuilderFixture::new();
    let unknown =
        [LpMetadataExtent { num_sectors: 8, target_type: 99, target_data: 0, target_source: 0 }];
    assert_eq!(f.import_extents(&unknown).unwrap_err(), LiblpError::InvalidTable);
}

#[test]
fn from_metadata_rejects_duplicate_names() {
    let f = BuilderFixture::new();
    let empty_part = LpMetadataPartition { num_extents: 0, ..f.part };
    let dup_parts = f.import(&[empty_part, empty_part], &[], &f.groups, &f.bdevs);
    assert_eq!(dup_parts.unwrap_err(), LiblpError::InvalidTable);
    let dup_groups = f.import(&[], &[], &[f.groups[0], f.groups[0]], &f.bdevs);
    assert_eq!(dup_groups.unwrap_err(), LiblpError::InvalidTable);
}

#[test]
fn from_metadata_requires_block_device_past_first_logical_sector() {
    // A block device too small for `(first_logical_sector + 1) * SECTOR_BYTES` is rejected on
    // import, matching what export would reject; one sector past `first_logical_sector` is enough.
    let f = BuilderFixture::new();
    let tiny = [LpMetadataBlockDevice { size: 2048 * LP_SECTOR_SIZE as u64, ..f.bdevs[0] }];
    let tiny_import = f.import(&[], &[], &f.groups, &tiny);
    assert_eq!(tiny_import.unwrap_err(), LiblpError::InvalidTable);
    let min = [LpMetadataBlockDevice { size: 2049 * LP_SECTOR_SIZE as u64, ..f.bdevs[0] }];
    let min_builder = f.import(&[], &[], &f.groups, &min).unwrap();
    let mut out = vec![0u8; f.geom.metadata_max_size as usize];
    min_builder.export(&mut AvbHashOps::default(), &mut out).unwrap();
}

#[test]
fn from_metadata_rejects_overlapping_extents() {
    let f = BuilderFixture::new();
    let overlap = [linear(2048, 16), linear(2056, 8)];
    assert_eq!(f.import_extents(&overlap).unwrap_err(), LiblpError::InvalidTable);
}

#[test]
fn from_metadata_rejects_retrofit_block_device() {
    let f = BuilderFixture::new();
    let retrofit = [LpMetadataBlockDevice { flags: LP_BLOCK_DEVICE_SLOT_SUFFIXED, ..f.bdevs[0] }];
    assert_eq!(f.import_bdevs(&retrofit).unwrap_err(), LiblpError::InvalidTable);
}

#[test]
fn from_metadata_rejects_empty_or_duplicate_block_device_names() {
    let f = BuilderFixture::new();
    let empty = [LpMetadataBlockDevice { partition_name: [0; LP_MAX_NAME_LEN], ..f.bdevs[0] }];
    assert_eq!(f.import_bdevs(&empty).unwrap_err(), LiblpError::InvalidTable);
    assert_eq!(f.import_bdevs(&[f.bdevs[0], f.bdevs[0]]).unwrap_err(), LiblpError::InvalidTable);
}

#[test]
fn export_rejects_group_over_maximum_size() {
    // The parser accepts a group whose partitions exceed its `maximum_size`, but export doesn't
    // write such a table.
    let f = BuilderFixture::new();
    let groups = [LpMetadataPartitionGroup { maximum_size: 4096, ..f.groups[0] }];
    let builder = f.import(&[f.part], &[linear(2048, 16)], &groups, &f.bdevs).unwrap();
    let mut out = vec![0u8; f.geom.metadata_max_size as usize];
    assert_eq!(
        builder.export(&mut AvbHashOps::default(), &mut out),
        Err(LiblpError::InsufficientSpace)
    );
}

#[test]
fn export_rejects_output_smaller_than_metadata_max_size() {
    let f = BuilderFixture::new();
    let builder = f.import_bdevs(&f.bdevs).unwrap();
    let mut out = vec![0u8; f.geom.metadata_max_size as usize - 1];
    assert_eq!(
        builder.export(&mut AvbHashOps::default(), &mut out),
        Err(LiblpError::BufferTooSmall)
    );
}

#[test]
fn builder_add_and_remove_partition() {
    let mut hasher = AvbHashOps::default();
    let geom = build_geometry(&mut hasher, 8192, 2, 4096);
    let bdevs = [LpMetadataBlockDevice {
        first_logical_sector: 256,
        alignment: 4096,
        alignment_offset: 0,
        size: 1024 * 1024,
        partition_name: fixed_name(SUPER_PARTITION_NAME),
        flags: 0,
    }];
    let groups = [LpMetadataPartitionGroup {
        name: fixed_name(liblp::DEFAULT_GROUP_NAME),
        flags: 0,
        maximum_size: 0,
    }];
    let raw = serialize_slot(&mut hasher, 0, &[], &[], &groups, &bdevs);
    let meta = parse_metadata(&geom, &raw, &mut hasher).unwrap();
    let mut builder = MetadataBuilder::from_metadata(&meta).unwrap();

    // Reject invalid LP names (empty, interior NUL, >36 bytes).
    assert_eq!(builder.add_partition(""), Err(LiblpError::InvalidName));
    assert_eq!(builder.add_partition("bad\0name"), Err(LiblpError::InvalidName));
    assert_eq!(builder.add_partition(&"a".repeat(37)), Err(LiblpError::InvalidName));

    // Add then grow, and reject a duplicate.
    builder.add_partition("custom_a").unwrap();
    builder.resize_partition("custom_a", 8192).unwrap();
    assert_eq!(builder.add_partition("custom_a"), Err(LiblpError::AlreadyExists));

    // A new partition starts empty, and a failed grow leaves it empty.
    builder.add_partition("too_big").unwrap();
    assert_eq!(
        builder.resize_partition("too_big", 64 * 1024 * 1024),
        Err(LiblpError::InsufficientSpace)
    );
    let mut out = vec![0u8; 8192];
    let len = builder.export(&mut hasher, &mut out).unwrap();
    let reparsed = parse_metadata(&geom, &out[..len], &mut hasher).unwrap();
    let p = reparsed.find_partition("custom_a").unwrap();
    assert_eq!(reparsed.partition_size(p).unwrap(), 8192);
    assert_eq!(reparsed.partition_size(reparsed.find_partition("too_big").unwrap()).unwrap(), 0);
    assert!(builder.remove_partition("too_big"));

    // Remove existing returns true; removing missing returns false.
    assert!(builder.remove_partition("custom_a"));
    assert!(!builder.remove_partition("nonexistent"));
    let len2 = builder.export(&mut hasher, &mut out).unwrap();
    let reparsed2 = parse_metadata(&geom, &out[..len2], &mut hasher).unwrap();
    assert!(reparsed2.find_partition("custom_a").is_none());

    // Missing default group returns InvalidTable (not NotFound).
    let no_default_groups =
        [LpMetadataPartitionGroup { name: fixed_name("other"), flags: 0, maximum_size: 0 }];
    let raw_no_def = serialize_slot(&mut hasher, 0, &[], &[], &no_default_groups, &bdevs);
    let meta_no_def = parse_metadata(&geom, &raw_no_def, &mut hasher).unwrap();
    let mut builder_no_def = MetadataBuilder::from_metadata(&meta_no_def).unwrap();
    assert_eq!(builder_no_def.add_partition("p"), Err(LiblpError::InvalidTable));
}

#[test]
fn export_rejects_metadata_larger_than_metadata_max_size() {
    let mut hasher = AvbHashOps::default();
    let geom = build_geometry(&mut hasher, 4096, 1, 4096);
    let bdevs = [LpMetadataBlockDevice {
        first_logical_sector: 256,
        alignment: 4096,
        alignment_offset: 0,
        size: 1024 * 1024,
        partition_name: fixed_name(SUPER_PARTITION_NAME),
        flags: 0,
    }];
    let groups = [LpMetadataPartitionGroup {
        name: fixed_name(liblp::DEFAULT_GROUP_NAME),
        flags: 0,
        maximum_size: 0,
    }];
    let raw = serialize_slot(&mut hasher, 0, &[], &[], &groups, &bdevs);
    let meta = parse_metadata(&geom, &raw, &mut hasher).unwrap();
    let mut builder = MetadataBuilder::from_metadata(&meta).unwrap();

    // Add partitions until the header and tables no longer fit in a 4 KiB slot.
    let mut out = vec![0u8; 4096];
    let mut exported = 0;
    let err = loop {
        builder.add_partition(&format!("p{exported}")).unwrap();
        match builder.export(&mut hasher, &mut out) {
            Ok(_) => exported += 1,
            Err(e) => break e,
        }
    };
    assert!(exported > 0);
    assert_eq!(err, LiblpError::InsufficientSpace);
}
