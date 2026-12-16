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

use crate::{super_empty_image, AvbHashOps, TEST_DATA_PATH};
use core::mem::size_of;
use liblp::{
    block_device_partition_name, get_backup_geometry_offset, get_backup_metadata_offset,
    get_geometry_region_size, get_primary_geometry_offset, get_primary_metadata_offset, group_name,
    parse, parse_geometry, parse_geometry_pair, parse_metadata, parse_super_empty_image,
    partition_name, LiblpError, LpMetadataBlockDevice, LpMetadataExtent, LpMetadataGeometry,
    LpMetadataHeader, LpMetadataPartition, LpMetadataPartitionGroup, DEFAULT_GROUP_NAME,
    LP_HEADER_FLAG_VIRTUAL_AB_DEVICE, LP_METADATA_GEOMETRY_MAGIC, LP_METADATA_GEOMETRY_SIZE,
    LP_METADATA_MINOR_VERSION_MAX, LP_PARTITION_ATTR_DYNDATA, LP_PARTITION_ATTR_READONLY,
    LP_PARTITION_ATTR_UPDATED, LP_PARTITION_RESERVED_BYTES, LP_SECTOR_SIZE, LP_TARGET_TYPE_LINEAR,
    LP_TARGET_TYPE_ZERO, SUPER_PARTITION_NAME,
};
use liblp_testutils::{
    build_geometry, fixed_name, make_super_prefix, serialize_slot, sha256, write_slot,
};
use std::fs;
use zerocopy::{FromBytes, IntoBytes};

/// Applies `edit` to the header of serialized metadata `slot` and recomputes its checksum.
fn tamper_header(slot: &mut [u8], edit: impl FnOnce(&mut LpMetadataHeader)) {
    let (hdr, _) = LpMetadataHeader::mut_from_prefix(slot).unwrap();
    edit(hdr);
    hdr.header_checksum = [0u8; 32];
    let digest =
        sha256(&mut AvbHashOps::default(), &hdr.as_bytes()[..size_of::<LpMetadataHeader>()]);
    hdr.header_checksum = digest;
}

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

#[test]
fn parse_rejects_non_v10_2_headers() {
    let mut hasher = AvbHashOps::default();
    let geom = build_geometry(&mut hasher, 4096, 1, 4096);
    let first_logical_sector = 128u64;
    let bdevs = [LpMetadataBlockDevice {
        first_logical_sector,
        alignment: 4096,
        alignment_offset: 0,
        size: 4 * 1024 * 1024,
        partition_name: fixed_name("super"),
        flags: 0,
    }];
    let groups =
        [LpMetadataPartitionGroup { name: fixed_name("default"), flags: 0, maximum_size: 0 }];
    let parts = [LpMetadataPartition {
        name: fixed_name("vendor_a"),
        attributes: LP_PARTITION_ATTR_READONLY,
        first_extent_index: 0,
        num_extents: 1,
        group_index: 0,
    }];
    let exts = [LpMetadataExtent {
        num_sectors: 8,
        target_type: LP_TARGET_TYPE_LINEAR,
        target_data: first_logical_sector,
        target_source: 0,
    }];
    let mut super_buf = make_super_prefix(&geom);

    for minor in [0u16, 1, LP_METADATA_MINOR_VERSION_MAX as u16 + 1] {
        let mut bad = serialize_slot(&mut hasher, 0, &parts, &exts, &groups, &bdevs);
        tamper_header(&mut bad, |hdr| {
            hdr.minor_version = minor;
        });
        write_slot(&mut super_buf, &geom, 0, &bad);
        assert_eq!(parse(&super_buf, 0, &mut hasher), Err(LiblpError::UnsupportedVersion));
    }

    let mut bad_size = serialize_slot(&mut hasher, 0, &parts, &exts, &groups, &bdevs);
    tamper_header(&mut bad_size, |hdr| {
        hdr.header_size = 128;
    });
    write_slot(&mut super_buf, &geom, 0, &bad_size);
    assert_eq!(parse(&super_buf, 0, &mut hasher), Err(LiblpError::InvalidHeader));
}

/// One-partition, one-extent v10.2 metadata used by the table validation tests.
struct TableFixture {
    geom: LpMetadataGeometry,
    bdevs: [LpMetadataBlockDevice; 1],
    groups: [LpMetadataPartitionGroup; 1],
    parts: [LpMetadataPartition; 1],
    exts: [LpMetadataExtent; 1],
}

impl TableFixture {
    const FIRST_LOGICAL_SECTOR: u64 = 128;

    fn new() -> Self {
        Self {
            geom: build_geometry(&mut AvbHashOps::default(), 4096, 1, 4096),
            bdevs: [LpMetadataBlockDevice {
                first_logical_sector: Self::FIRST_LOGICAL_SECTOR,
                alignment: 4096,
                alignment_offset: 0,
                size: 1024 * 1024, // 2048 sectors
                partition_name: fixed_name("super"),
                flags: 0,
            }],
            groups: [LpMetadataPartitionGroup {
                name: fixed_name("default"),
                flags: 0,
                maximum_size: 0,
            }],
            parts: [LpMetadataPartition {
                name: fixed_name("system_a"),
                attributes: LP_PARTITION_ATTR_READONLY,
                first_extent_index: 0,
                num_extents: 1,
                group_index: 0,
            }],
            exts: [LpMetadataExtent {
                num_sectors: 64,
                target_type: LP_TARGET_TYPE_LINEAR,
                target_data: Self::FIRST_LOGICAL_SECTOR,
                target_source: 0,
            }],
        }
    }

    /// Serializes a slot with the fixture's groups and the given tables.
    fn slot(
        &self,
        parts: &[LpMetadataPartition],
        exts: &[LpMetadataExtent],
        bdevs: &[LpMetadataBlockDevice],
    ) -> Vec<u8> {
        serialize_slot(&mut AvbHashOps::default(), 0, parts, exts, &self.groups, bdevs)
    }

    /// Serializes the unmodified fixture.
    fn valid_slot(&self) -> Vec<u8> {
        self.slot(&self.parts, &self.exts, &self.bdevs)
    }

    /// Serializes the fixture with partition entry 0 replaced by `edit(partition)`.
    fn slot_with_partition(&self, edit: impl FnOnce(&mut LpMetadataPartition)) -> Vec<u8> {
        let mut parts = self.parts;
        edit(&mut parts[0]);
        self.slot(&parts, &self.exts, &self.bdevs)
    }

    /// Serializes the fixture with extent 0 replaced by `edit(extent)`.
    fn slot_with_extent(&self, edit: impl FnOnce(&mut LpMetadataExtent)) -> Vec<u8> {
        let mut exts = self.exts;
        edit(&mut exts[0]);
        self.slot(&self.parts, &exts, &self.bdevs)
    }
}

/// Parses `slot` as slot 0 of a `super` with geometry `geom`, returning the partition count.
fn parse_slot(geom: &LpMetadataGeometry, slot: &[u8]) -> Result<usize, LiblpError> {
    let mut super_buf = make_super_prefix(geom);
    write_slot(&mut super_buf, geom, 0, slot);
    parse(&super_buf, 0, &mut AvbHashOps::default()).map(|m| m.partitions.len())
}

#[test]
fn parse_rejects_bad_table_descriptors() {
    let f = TableFixture::new();
    let valid = f.valid_slot();
    assert_eq!(parse_slot(&f.geom, &valid), Ok(1), "baseline fixture must parse");

    // Entry size must match the struct, and each table must lie inside `tables_size`.
    for edit in [
        |hdr: &mut LpMetadataHeader| hdr.partitions.entry_size += 1,
        |hdr: &mut LpMetadataHeader| hdr.extents.num_entries = 1000,
        |hdr: &mut LpMetadataHeader| hdr.groups.offset = u32::MAX,
    ] {
        let mut bad = valid.clone();
        tamper_header(&mut bad, edit);
        assert_eq!(parse_slot(&f.geom, &bad), Err(LiblpError::InvalidTable));
    }
    // `tables_size` itself must fit in the slot.
    let mut bad = valid.clone();
    tamper_header(&mut bad, |hdr| hdr.tables_size = f.geom.metadata_max_size + 1);
    assert_eq!(parse_slot(&f.geom, &bad), Err(LiblpError::InvalidHeader));
}

#[test]
fn parse_rejects_bad_partition_references_and_attributes() {
    let f = TableFixture::new();
    let past_extents = f.slot_with_partition(|p| p.num_extents = 2);
    assert_eq!(parse_slot(&f.geom, &past_extents), Err(LiblpError::InvalidTable));
    let missing_group = f.slot_with_partition(|p| p.group_index = 1);
    assert_eq!(parse_slot(&f.geom, &missing_group), Err(LiblpError::InvalidTable));
    let unknown_attr = f.slot_with_partition(|p| p.attributes = 1 << 31);
    assert_eq!(parse_slot(&f.geom, &unknown_attr), Err(LiblpError::InvalidTable));
}

#[test]
fn parse_accepts_v10_2_attributes_and_empty_names() {
    let f = TableFixture::new();
    let updated = f.slot_with_partition(|p| p.attributes |= LP_PARTITION_ATTR_UPDATED);
    assert_eq!(parse_slot(&f.geom, &updated), Ok(1), "UPDATED is valid in v10.2");
    let dyndata = f.slot_with_partition(|p| p.attributes |= LP_PARTITION_ATTR_DYNDATA);
    assert_eq!(parse_slot(&f.geom, &dyndata), Ok(1), "DYNDATA is valid in v10.2");
    // Like Android `reader.cpp`, names are only checked when they are used.
    let empty_name = f.slot_with_partition(|p| p.name = fixed_name(""));
    assert_eq!(parse_slot(&f.geom, &empty_name), Ok(1));
}

#[test]
fn parse_rejects_linear_extent_on_missing_block_device() {
    let f = TableFixture::new();
    let slot = f.slot_with_extent(|e| e.target_source = 1);
    assert_eq!(parse_slot(&f.geom, &slot), Err(LiblpError::InvalidTable));
}

#[test]
fn parse_leaves_extent_ranges_and_types_to_users() {
    // Like Android `reader.cpp`, out-of-bounds LINEAR sectors, ZERO target_data, and unknown
    // target types are accepted at parse time and enforced where the extents are used.
    let f = TableFixture::new();
    let oob = f.slot_with_extent(|e| e.target_data = TableFixture::FIRST_LOGICAL_SECTOR - 1);
    assert_eq!(parse_slot(&f.geom, &oob), Ok(1));
    let zero = f.slot_with_extent(|e| {
        *e = LpMetadataExtent {
            num_sectors: 8,
            target_type: LP_TARGET_TYPE_ZERO,
            target_data: 64,
            target_source: 0,
        }
    });
    assert_eq!(parse_slot(&f.geom, &zero), Ok(1));
    let unknown = f.slot_with_extent(|e| e.target_type = LP_TARGET_TYPE_ZERO + 1);
    assert_eq!(parse_slot(&f.geom, &unknown), Ok(1));
}

#[test]
fn parse_requires_super_block_device_after_metadata() {
    let f = TableFixture::new();
    let no_bdevs = f.slot(&f.parts, &f.exts, &[]);
    assert_eq!(parse_slot(&f.geom, &no_bdevs), Err(LiblpError::InvalidTable));
    // The metadata region must end before the first logical sector.
    let mut bdevs = f.bdevs;
    bdevs[0].first_logical_sector = 1; // 512 B, inside the metadata region
    let overlapping = f.slot(&f.parts, &f.exts, &bdevs);
    assert_eq!(parse_slot(&f.geom, &overlapping), Err(LiblpError::InvalidTable));
}

#[test]
fn parse_checks_geometry_limits() {
    let f = TableFixture::new();
    let valid = f.valid_slot();
    let mut hasher = AvbHashOps::default();
    // `logical_block_size` is not validated at parse time.
    let lbs_zero_geom = build_geometry(&mut hasher, 4096, 1, 0);
    assert_eq!(parse_slot(&lbs_zero_geom, &valid), Ok(1));
    // `metadata_max_size` must be a multiple of 512.
    let bad_geom = build_geometry(&mut hasher, 4096 + 1, 1, 4096);
    let mut super_buf = make_super_prefix(&bad_geom);
    let p_off = LP_PARTITION_RESERVED_BYTES as usize + 2 * 4096;
    super_buf[p_off..p_off + valid.len()].copy_from_slice(&valid);
    assert_eq!(parse(&super_buf, 0, &mut hasher), Err(LiblpError::InvalidHeader));
}

#[test]
fn parse_falls_back_to_backup_geometry_with_invalid_limits() {
    // A primary geometry with a valid checksum over invalid limits (`metadata_slot_count == 0`)
    // must not hide a valid backup geometry.
    let f = TableFixture::new();
    let mut hasher = AvbHashOps::default();
    let mut super_buf = make_super_prefix(&f.geom);
    write_slot(&mut super_buf, &f.geom, 0, &f.valid_slot());
    let bad_primary = build_geometry(&mut hasher, 4096, 0, 4096);
    let p_geom = get_primary_geometry_offset();
    super_buf[p_geom..p_geom + size_of::<LpMetadataGeometry>()]
        .copy_from_slice(bad_primary.as_bytes());
    let recovered = parse(&super_buf, 0, &mut hasher)
        .expect("primary geometry with invalid limits must fall back to valid backup geometry");
    assert_eq!(
        recovered.partition_size(recovered.find_partition("system_a").unwrap()).unwrap(),
        32768
    );
}

#[test]
fn primary_corrupt_falls_back_to_backup_geometry_and_metadata() {
    let mut buffer =
        fs::read(format!("{TEST_DATA_PATH}/super.bin")).expect("Failed to read testdata/super.bin");
    let mut hasher = AvbHashOps::default();
    let orig = parse(&buffer, 0, &mut hasher).unwrap();
    let orig_geom = orig.geometry;
    let orig_max_sz = orig_geom.metadata_max_size;
    let orig_sys_a_sz = orig.partition_size(orig.find_partition("system_a").unwrap()).unwrap();

    // Corrupt primary geometry and primary slot 0 metadata header.
    let p_geom = get_primary_geometry_offset();
    buffer[p_geom] ^= 0xff;
    let p_slot0 = get_primary_metadata_offset(&orig_geom, 0).unwrap();
    buffer[p_slot0] ^= 0xff;

    let geom_pair = &buffer[p_geom..p_geom + get_geometry_region_size()];
    let parsed_geom =
        parse_geometry_pair(geom_pair, &mut hasher).expect("backup geometry must parse");
    let max_sz = parsed_geom.metadata_max_size;
    assert_eq!(max_sz, orig_max_sz, "backup geometry max_size mismatch");

    let recovered = parse(&buffer, 0, &mut hasher).expect("backup slot 0 must parse");
    let rec_sz = recovered.partition_size(recovered.find_partition("system_a").unwrap()).unwrap();
    assert_eq!(rec_sz, orig_sys_a_sz, "recovered system_a size must match original");

    // The bounded entry points only need the geometry pair plus one slot's worth of bytes.
    let b_slot0 = get_backup_metadata_offset(&parsed_geom, 0).unwrap();
    let slot = &buffer[b_slot0..b_slot0 + max_sz as usize];
    let bounded = parse_metadata(&parsed_geom, slot, &mut hasher)
        .expect("backup slot 0 must parse from a single-slot buffer");
    assert_eq!(
        bounded.partition_size(bounded.find_partition("system_a").unwrap()).unwrap(),
        orig_sys_a_sz
    );
    assert_eq!(
        parse_metadata(&parsed_geom, &buffer[p_slot0..p_slot0 + max_sz as usize], &mut hasher)
            .err(),
        Some(LiblpError::InvalidMagic),
        "the corrupted primary slot must not parse on its own"
    );
    assert_eq!(
        parse_geometry_pair(&geom_pair[..get_geometry_region_size() - 1], &mut hasher),
        Err(LiblpError::BufferTooSmall)
    );
    buffer[get_backup_geometry_offset()] ^= 0xff;
    assert!(
        parse_geometry_pair(&buffer[p_geom..p_geom + get_geometry_region_size()], &mut hasher)
            .is_err(),
        "both geometry copies corrupt must fail"
    );
}

#[test]
fn parse_metadata_accepts_exact_v10_2_slice() {
    let mut hasher = AvbHashOps::default();
    let geom = build_geometry(&mut hasher, 4096, 1, 4096);
    let first_logical_sector = 128u64;
    let bdevs = [LpMetadataBlockDevice {
        first_logical_sector,
        alignment: 4096,
        alignment_offset: 0,
        size: 4 * 1024 * 1024,
        partition_name: fixed_name("super"),
        flags: 0,
    }];
    let groups =
        [LpMetadataPartitionGroup { name: fixed_name("default"), flags: 0, maximum_size: 0 }];
    let parts = [LpMetadataPartition {
        name: fixed_name("vendor_a"),
        attributes: LP_PARTITION_ATTR_READONLY,
        first_extent_index: 0,
        num_extents: 1,
        group_index: 0,
    }];
    let exts = [LpMetadataExtent {
        num_sectors: 8,
        target_type: LP_TARGET_TYPE_LINEAR,
        target_data: first_logical_sector,
        target_source: 0,
    }];

    let raw = serialize_slot(&mut hasher, 0, &parts, &exts, &groups, &bdevs);
    let m = parse_metadata(&geom, &raw, &mut hasher).expect("v10.2 metadata slot must parse");
    let hdr_sz = m.metadata.header_size;
    assert_eq!(hdr_sz, size_of::<LpMetadataHeader>() as u32, "v10.2 header_size is 256");
    assert_eq!(m.partition_size(m.find_partition("vendor_a").unwrap()).unwrap(), 4096);

    // A slot truncated inside its tables or header must not parse.
    assert_eq!(
        parse_metadata(&geom, &raw[..raw.len() - 1], &mut hasher),
        Err(LiblpError::BufferTooSmall)
    );
    assert_eq!(
        parse_metadata(&geom, &raw[..size_of::<LpMetadataHeader>() - 1], &mut hasher),
        Err(LiblpError::BufferTooSmall)
    );
}

#[test]
fn parser_enforces_metadata_max_size_bounds() {
    let mut hasher = AvbHashOps::default();
    // metadata_max_size < size_of::<LpMetadataHeader>() (256) must be rejected.
    let tiny_geom = build_geometry(&mut hasher, 0, 2, 4096);
    let raw_buf = [0u8; 512];
    assert_eq!(parse_metadata(&tiny_geom, &raw_buf, &mut hasher), Err(LiblpError::InvalidHeader));

    // header_size + tables_size > metadata_max_size must be rejected even when
    // tables_size <= metadata_max_size.
    let geom = build_geometry(&mut hasher, 512, 2, 4096);
    let bdevs = [LpMetadataBlockDevice {
        first_logical_sector: 2048,
        alignment: 4096,
        alignment_offset: 0,
        size: 16 * 1024 * 1024,
        partition_name: fixed_name(SUPER_PARTITION_NAME),
        flags: 0,
    }];
    let groups =
        [LpMetadataPartitionGroup { name: fixed_name("default"), flags: 0, maximum_size: 0 }];
    // 5 partitions * 52B + 1 group * 48B + 1 bdev * 64B = 372B tables_size;
    // 256B header + 372B tables = 628B > 512B metadata_max_size.
    let parts = [
        LpMetadataPartition {
            name: fixed_name("p0"),
            attributes: 0,
            first_extent_index: 0,
            num_extents: 0,
            group_index: 0,
        },
        LpMetadataPartition {
            name: fixed_name("p1"),
            attributes: 0,
            first_extent_index: 0,
            num_extents: 0,
            group_index: 0,
        },
        LpMetadataPartition {
            name: fixed_name("p2"),
            attributes: 0,
            first_extent_index: 0,
            num_extents: 0,
            group_index: 0,
        },
        LpMetadataPartition {
            name: fixed_name("p3"),
            attributes: 0,
            first_extent_index: 0,
            num_extents: 0,
            group_index: 0,
        },
        LpMetadataPartition {
            name: fixed_name("p4"),
            attributes: 0,
            first_extent_index: 0,
            num_extents: 0,
            group_index: 0,
        },
    ];
    let raw = serialize_slot(&mut hasher, 0, &parts, &[], &groups, &bdevs);
    assert!(raw.len() > 512 && raw.len() - size_of::<LpMetadataHeader>() <= 512);
    assert_eq!(parse_metadata(&geom, &raw, &mut hasher), Err(LiblpError::InvalidHeader));
}

#[test]
fn parse_super_empty_image_rejects_malformed_blobs() {
    let mut hasher = AvbHashOps::default();
    let geom = build_geometry(&mut hasher, 8192, 2, 4096);
    let bdevs = [LpMetadataBlockDevice {
        first_logical_sector: 256,
        alignment: 4096,
        alignment_offset: 0,
        size: 2 * 1024 * 1024,
        partition_name: fixed_name(SUPER_PARTITION_NAME),
        flags: 0,
    }];
    let groups = [LpMetadataPartitionGroup {
        name: fixed_name(DEFAULT_GROUP_NAME),
        flags: 0,
        maximum_size: 0,
    }];
    let raw = serialize_slot(&mut hasher, 0, &[], &[], &groups, &bdevs);
    let super_empty = super_empty_image(&geom, &raw);
    assert!(parse_super_empty_image(&super_empty, &mut hasher).is_ok(), "baseline must parse");

    assert_eq!(
        parse_super_empty_image(&super_empty[..16], &mut hasher),
        Err(LiblpError::BufferTooSmall)
    );
    let mut bad_geom_blob = super_empty.clone();
    bad_geom_blob[0] ^= 0xff;
    assert_eq!(parse_super_empty_image(&bad_geom_blob, &mut hasher), Err(LiblpError::InvalidMagic));
    let mut bad_slot_blob = super_empty.clone();
    bad_slot_blob[LP_METADATA_GEOMETRY_SIZE as usize] ^= 0xff;
    assert_eq!(parse_super_empty_image(&bad_slot_blob, &mut hasher), Err(LiblpError::InvalidMagic));
}
