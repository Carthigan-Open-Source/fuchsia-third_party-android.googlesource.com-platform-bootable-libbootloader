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

//! Tests for `MetadataBuilder::import_partitions` (`update-super`).

use crate::{super_empty_image, AvbHashOps};
use liblp::{
    parse_metadata, parse_super_empty_image, partition_name, AbSlot, LiblpError,
    LpMetadataBlockDevice, LpMetadataExtent, LpMetadataGeometry, LpMetadataPartition,
    LpMetadataPartitionGroup, MetadataBuilder, COW_GROUP_NAME, DEFAULT_GROUP_NAME,
    LP_HEADER_FLAG_VIRTUAL_AB_DEVICE, LP_PARTITION_ATTR_READONLY, LP_TARGET_TYPE_LINEAR,
    SUPER_PARTITION_NAME,
};
use liblp_testutils::{build_geometry, fixed_name, serialize_slot};

fn geometry(hasher: &mut AvbHashOps) -> LpMetadataGeometry {
    build_geometry(hasher, 8192, 2, 4096)
}

fn super_bdevs() -> [LpMetadataBlockDevice; 1] {
    [LpMetadataBlockDevice {
        first_logical_sector: 256,
        alignment: 4096,
        alignment_offset: 0,
        size: 2 * 1024 * 1024,
        partition_name: fixed_name(SUPER_PARTITION_NAME),
        flags: 0,
    }]
}

/// Returns the `default` group (with `default_max` as its `maximum_size`) and the `cow` group.
fn groups(default_max: u64) -> [LpMetadataPartitionGroup; 2] {
    [
        LpMetadataPartitionGroup {
            name: fixed_name(DEFAULT_GROUP_NAME),
            flags: 0,
            maximum_size: default_max,
        },
        LpMetadataPartitionGroup { name: fixed_name(COW_GROUP_NAME), flags: 0, maximum_size: 0 },
    ]
}

fn linear(target_data: u64, num_sectors: u64) -> LpMetadataExtent {
    LpMetadataExtent {
        num_sectors,
        target_type: LP_TARGET_TYPE_LINEAR,
        target_data,
        target_source: 0,
    }
}

fn partition(
    name: &str,
    attributes: u32,
    first_extent_index: u32,
    num_extents: u32,
    group_index: u32,
) -> LpMetadataPartition {
    LpMetadataPartition {
        name: fixed_name(name),
        attributes,
        first_extent_index,
        num_extents,
        group_index,
    }
}

/// Extents of the old layout: system_a, scratch, cow_snap, and persist_data (16 KiB).
fn old_exts() -> [LpMetadataExtent; 4] {
    [linear(256, 16), linear(272, 8), linear(280, 8), linear(300, 32)]
}

/// Old layout: system_a (dropped on A/B as the current slot), scratch (dropped), cow_snap
/// (dropped), persist_data (preserved, 16 KiB).
fn old_slot(hasher: &mut AvbHashOps) -> Vec<u8> {
    let old_parts = [
        partition("system_a", 0, 0, 1, 0),
        partition("scratch", 0, 1, 1, 0),
        partition("cow_snap", 0, 2, 1, 1),
        partition("persist_data", LP_PARTITION_ATTR_READONLY, 3, 1, 0),
    ];
    serialize_slot(hasher, 0, &old_parts, &old_exts(), &groups(20 * 1024), &super_bdevs())
}

/// New layout with empty `system_a` and `persist_data` placeholders.
fn new_parts() -> [LpMetadataPartition; 2] {
    [partition("system_a", 0, 0, 0, 0), partition("persist_data", 0, 0, 0, 0)]
}

fn builder_for(
    hasher: &mut AvbHashOps,
    flags: u32,
    parts: &[LpMetadataPartition],
    exts: &[LpMetadataExtent],
    groups: &[LpMetadataPartitionGroup],
    bdevs: &[LpMetadataBlockDevice],
) -> MetadataBuilder {
    let raw = serialize_slot(hasher, flags, parts, exts, groups, bdevs);
    let meta = parse_metadata(&geometry(hasher), &raw, hasher).unwrap();
    MetadataBuilder::from_metadata(&meta).unwrap()
}

/// Exports `builder` and returns the exact serialized slot bytes.
fn export(builder: &MetadataBuilder, hasher: &mut AvbHashOps) -> Vec<u8> {
    let mut out = vec![0u8; 8192];
    let len = builder.export(hasher, &mut out).unwrap();
    out.truncate(len);
    out
}

#[test]
fn ab_slot_suffix_and_other() {
    assert_eq!(AbSlot::A.suffix(), "_a");
    assert_eq!(AbSlot::B.suffix(), "_b");
    assert_eq!(AbSlot::A.other(), AbSlot::B);
    assert_eq!(AbSlot::B.other(), AbSlot::A);
}

#[test]
fn import_partitions_drops_current_slot_scratch_and_cow_partitions() {
    let mut hasher = AvbHashOps::default();
    let geom = geometry(&mut hasher);
    let old_raw = old_slot(&mut hasher);
    let old_meta = parse_metadata(&geom, &old_raw, &mut hasher).unwrap();

    // Parse a super_empty.img with a 0-byte `persist_data` placeholder + `system_a` and import
    // the preserved partitions.
    let new_raw = serialize_slot(
        &mut hasher,
        LP_HEADER_FLAG_VIRTUAL_AB_DEVICE,
        &new_parts(),
        &[],
        &groups(20 * 1024),
        &super_bdevs(),
    );
    let super_empty = super_empty_image(&geom, &new_raw);
    let new_meta = parse_super_empty_image(&super_empty, &mut hasher).unwrap();
    let mut builder = MetadataBuilder::from_metadata(&new_meta).unwrap();
    builder.import_partitions(&old_meta, Some(AbSlot::A)).unwrap();
    let out = export(&builder, &mut hasher);
    let imported = parse_metadata(&geom, &out, &mut hasher).unwrap();
    assert!(imported.find_partition("scratch").is_none());
    assert!(imported.find_partition("cow_snap").is_none());
    let sys = imported.find_partition("system_a").unwrap();
    assert_eq!(imported.partition_size(sys).unwrap(), 0);
    let pd = imported.find_partition("persist_data").unwrap();
    assert_eq!(imported.partition_size(pd).unwrap(), 16 * 1024);
}

#[test]
fn import_preserves_partition_matches_import_partitions() {
    let mut hasher = AvbHashOps::default();
    let geom = geometry(&mut hasher);
    let old_raw = old_slot(&mut hasher);
    let old_meta = parse_metadata(&geom, &old_raw, &mut hasher).unwrap();
    let builder =
        builder_for(&mut hasher, 0, &new_parts(), &[], &groups(20 * 1024), &super_bdevs());
    let preserved = |slot| {
        old_meta
            .partitions
            .iter()
            .filter(|p| builder.import_preserves_partition(&old_meta, p, slot).unwrap())
            .map(|p| partition_name(p).unwrap())
            .collect::<Vec<_>>()
    };
    assert_eq!(preserved(Some(AbSlot::A)), ["persist_data"]);
    // On a non-A/B device, slot-suffixed partitions are kept too.
    assert_eq!(preserved(None), ["system_a", "persist_data"]);
}

#[test]
fn import_partitions_keeps_new_attributes_of_existing_partition() {
    let mut hasher = AvbHashOps::default();
    let geom = geometry(&mut hasher);
    let old_raw = old_slot(&mut hasher);
    let old_meta = parse_metadata(&geom, &old_raw, &mut hasher).unwrap();
    let mut builder = builder_for(
        &mut hasher,
        LP_HEADER_FLAG_VIRTUAL_AB_DEVICE,
        &new_parts(),
        &[],
        &groups(20 * 1024),
        &super_bdevs(),
    );
    builder.import_partitions(&old_meta, Some(AbSlot::A)).unwrap();
    let out = export(&builder, &mut hasher);
    let imported = parse_metadata(&geom, &out, &mut hasher).unwrap();
    // Like Android `ImportPartition`, a partition already present in the new metadata keeps
    // the new attributes.
    let pd = imported.find_partition("persist_data").unwrap();
    assert_eq!({ pd.attributes }, 0);
}

#[test]
fn import_partitions_accepts_group_filled_exactly() {
    let mut hasher = AvbHashOps::default();
    let geom = geometry(&mut hasher);
    let old_raw = old_slot(&mut hasher);
    let old_meta = parse_metadata(&geom, &old_raw, &mut hasher).unwrap();
    let mut builder = builder_for(
        &mut hasher,
        LP_HEADER_FLAG_VIRTUAL_AB_DEVICE,
        &new_parts(),
        &[],
        &groups(16 * 1024),
        &super_bdevs(),
    );
    builder.import_partitions(&old_meta, Some(AbSlot::A)).unwrap();
    let out = export(&builder, &mut hasher);
    let imported = parse_metadata(&geom, &out, &mut hasher).unwrap();
    let pd = imported.find_partition("persist_data").unwrap();
    assert_eq!(imported.partition_size(pd).unwrap(), 16 * 1024);
}

#[test]
fn import_partitions_on_non_ab_device_keeps_slot_suffixed_partitions() {
    let mut hasher = AvbHashOps::default();
    let geom = geometry(&mut hasher);
    let old_raw = old_slot(&mut hasher);
    let old_meta = parse_metadata(&geom, &old_raw, &mut hasher).unwrap();
    // A non-A/B device (no slot suffix) preserves `_a`-suffixed partitions as well.
    let mut builder = builder_for(&mut hasher, 0, &[], &[], &groups(0), &super_bdevs());
    builder.import_partitions(&old_meta, None).unwrap();
    let out = export(&builder, &mut hasher);
    let imported = parse_metadata(&geom, &out, &mut hasher).unwrap();
    assert!(imported.find_partition("system_a").is_some());
    assert!(imported.find_partition("scratch").is_none());
    assert!(imported.find_partition("cow_snap").is_none());
}

#[test]
fn import_partitions_keeps_old_attributes_of_new_partition() {
    let mut hasher = AvbHashOps::default();
    let geom = geometry(&mut hasher);
    let old_raw = old_slot(&mut hasher);
    let old_meta = parse_metadata(&geom, &old_raw, &mut hasher).unwrap();
    // Partitions missing from the new metadata keep their old attributes.
    let mut builder = builder_for(&mut hasher, 0, &[], &[], &groups(0), &super_bdevs());
    builder.import_partitions(&old_meta, None).unwrap();
    let out = export(&builder, &mut hasher);
    let imported = parse_metadata(&geom, &out, &mut hasher).unwrap();
    let pd = imported.find_partition("persist_data").unwrap();
    assert_eq!({ pd.attributes }, LP_PARTITION_ATTR_READONLY);
}

#[test]
fn import_partitions_from_slot_b_without_virtual_ab_keeps_other_slot() {
    let mut hasher = AvbHashOps::default();
    let geom = geometry(&mut hasher);
    let old_raw = old_slot(&mut hasher);
    let old_meta = parse_metadata(&geom, &old_raw, &mut hasher).unwrap();
    // Booted from slot b, the current slot's partitions are dropped but (without Virtual A/B)
    // the other slot's `system_a` is preserved, matching fastbootd's `UpdateSuper`.
    let mut builder = builder_for(&mut hasher, 0, &[], &[], &groups(0), &super_bdevs());
    builder.import_partitions(&old_meta, Some(AbSlot::B)).unwrap();
    let out = export(&builder, &mut hasher);
    let imported = parse_metadata(&geom, &out, &mut hasher).unwrap();
    assert!(imported.find_partition("system_a").is_some());
    assert!(imported.find_partition("persist_data").is_some());
}

#[test]
fn import_partitions_from_slot_b_with_virtual_ab_drops_other_slot() {
    let mut hasher = AvbHashOps::default();
    let geom = geometry(&mut hasher);
    let old_raw = old_slot(&mut hasher);
    let old_meta = parse_metadata(&geom, &old_raw, &mut hasher).unwrap();
    // With Virtual A/B the other slot's partitions are dropped too.
    let mut builder = builder_for(
        &mut hasher,
        LP_HEADER_FLAG_VIRTUAL_AB_DEVICE,
        &[],
        &[],
        &groups(0),
        &super_bdevs(),
    );
    builder.import_partitions(&old_meta, Some(AbSlot::B)).unwrap();
    let out = export(&builder, &mut hasher);
    let imported = parse_metadata(&geom, &out, &mut hasher).unwrap();
    assert!(imported.find_partition("system_a").is_none());
    assert!(imported.find_partition("persist_data").is_some());
}

#[test]
fn import_partitions_rejects_group_maximum_size_overflow() {
    let mut hasher = AvbHashOps::default();
    let geom = geometry(&mut hasher);
    let old_raw = old_slot(&mut hasher);
    let old_meta = parse_metadata(&geom, &old_raw, &mut hasher).unwrap();
    let mut builder = builder_for(
        &mut hasher,
        LP_HEADER_FLAG_VIRTUAL_AB_DEVICE,
        &[],
        &[],
        &groups(12 * 1024),
        &super_bdevs(),
    );
    assert_eq!(
        builder.import_partitions(&old_meta, Some(AbSlot::A)),
        Err(LiblpError::IncompatibleLayout)
    );
}

#[test]
fn import_partitions_rejects_non_empty_existing_partition() {
    let mut hasher = AvbHashOps::default();
    let geom = geometry(&mut hasher);
    let old_raw = old_slot(&mut hasher);
    let old_meta = parse_metadata(&geom, &old_raw, &mut hasher).unwrap();
    let mut builder = builder_for(
        &mut hasher,
        LP_HEADER_FLAG_VIRTUAL_AB_DEVICE,
        &[partition("persist_data", 0, 0, 1, 0)],
        &[linear(500, 8)],
        &groups(20 * 1024),
        &super_bdevs(),
    );
    assert_eq!(
        builder.import_partitions(&old_meta, Some(AbSlot::A)),
        Err(LiblpError::IncompatibleLayout)
    );
}

#[test]
fn import_partitions_rejects_overlap_with_existing_partition() {
    let mut hasher = AvbHashOps::default();
    let geom = geometry(&mut hasher);
    let old_raw = old_slot(&mut hasher);
    let old_meta = parse_metadata(&geom, &old_raw, &mut hasher).unwrap();
    // `system_a` at 304 overlaps the preserved `persist_data` at [300, 332).
    let mut builder = builder_for(
        &mut hasher,
        LP_HEADER_FLAG_VIRTUAL_AB_DEVICE,
        &[partition("system_a", 0, 0, 1, 0)],
        &[linear(304, 8)],
        &groups(0),
        &super_bdevs(),
    );
    assert_eq!(
        builder.import_partitions(&old_meta, Some(AbSlot::A)),
        Err(LiblpError::IncompatibleLayout)
    );
}

#[test]
fn import_partitions_missing_group_leaves_builder_untouched() {
    let mut hasher = AvbHashOps::default();
    let geom = geometry(&mut hasher);
    let old_raw = old_slot(&mut hasher);
    let old_meta = parse_metadata(&geom, &old_raw, &mut hasher).unwrap();
    let other_groups =
        [LpMetadataPartitionGroup { name: fixed_name("other"), flags: 0, maximum_size: 0 }];
    let mut builder = builder_for(
        &mut hasher,
        LP_HEADER_FLAG_VIRTUAL_AB_DEVICE,
        &[],
        &[],
        &other_groups,
        &super_bdevs(),
    );
    assert_eq!(
        builder.import_partitions(&old_meta, Some(AbSlot::A)),
        Err(LiblpError::IncompatibleLayout)
    );
    let out = export(&builder, &mut hasher);
    let after = parse_metadata(&geom, &out, &mut hasher).unwrap();
    assert!(after.partitions.is_empty());
}

#[test]
fn import_partitions_rolls_back_when_later_partition_fails() {
    let mut hasher = AvbHashOps::default();
    let geom = geometry(&mut hasher);
    // The first preserved partition imports, then the second fails on its missing group.
    let old_groups = [
        LpMetadataPartitionGroup {
            name: fixed_name(DEFAULT_GROUP_NAME),
            flags: 0,
            maximum_size: 0,
        },
        LpMetadataPartitionGroup { name: fixed_name("vanished"), flags: 0, maximum_size: 0 },
    ];
    let old_parts = [partition("keep_first", 0, 0, 1, 0), partition("fail_second", 0, 1, 1, 1)];
    let old_raw =
        serialize_slot(&mut hasher, 0, &old_parts, &old_exts()[..2], &old_groups, &super_bdevs());
    let old_meta = parse_metadata(&geom, &old_raw, &mut hasher).unwrap();
    let mut builder = builder_for(
        &mut hasher,
        LP_HEADER_FLAG_VIRTUAL_AB_DEVICE,
        &[],
        &[],
        &groups(0),
        &super_bdevs(),
    );
    assert_eq!(
        builder.import_partitions(&old_meta, Some(AbSlot::A)),
        Err(LiblpError::IncompatibleLayout)
    );
    let out = export(&builder, &mut hasher);
    let after = parse_metadata(&geom, &out, &mut hasher).unwrap();
    assert!(after.find_partition("keep_first").is_none());
}

#[test]
fn import_partitions_rejects_incompatible_block_devices() {
    let mut hasher = AvbHashOps::default();
    let geom = geometry(&mut hasher);
    let old_raw = old_slot(&mut hasher);
    let old_meta = parse_metadata(&geom, &old_raw, &mut hasher).unwrap();
    let diff_bdevs = [LpMetadataBlockDevice { size: 4 * 1024 * 1024, ..super_bdevs()[0] }];
    let mut builder = builder_for(
        &mut hasher,
        LP_HEADER_FLAG_VIRTUAL_AB_DEVICE,
        &[],
        &[],
        &groups(0),
        &diff_bdevs,
    );
    assert_eq!(
        builder.import_partitions(&old_meta, Some(AbSlot::A)),
        Err(LiblpError::IncompatibleLayout)
    );
}
