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

//! Tests for `MetadataBuilder::export` serialization.

use crate::{resize_partition, AvbHashOps};
use liblp::{
    parse_metadata, LiblpError, LpMetadataBlockDevice, LpMetadataExtent, LpMetadataPartition,
    LpMetadataPartitionGroup, MetadataBuilder, LP_PARTITION_ATTR_READONLY,
    LP_PARTITION_ATTR_UPDATED, LP_TARGET_TYPE_LINEAR,
};
use liblp_testutils::{build_geometry, fixed_name, serialize_slot};

#[test]
fn export_validates_groups() {
    let mut hasher = AvbHashOps::default();
    let geom = build_geometry(&mut hasher, 4096, 2, 4096);
    let first_logical_sector = 128u64;
    let bdevs = [LpMetadataBlockDevice {
        first_logical_sector,
        alignment: 4096,
        alignment_offset: 0,
        size: 1024 * 1024,
        partition_name: fixed_name("super"),
        flags: 0,
    }];
    let parts = [
        LpMetadataPartition {
            name: fixed_name("system_a"),
            attributes: LP_PARTITION_ATTR_READONLY,
            first_extent_index: 0,
            num_extents: 1,
            group_index: 0,
        },
        LpMetadataPartition {
            name: fixed_name("vendor_a"),
            attributes: LP_PARTITION_ATTR_READONLY,
            first_extent_index: 1,
            num_extents: 1,
            group_index: 0,
        },
    ];
    let exts = [
        LpMetadataExtent {
            num_sectors: 16, // 8 KiB
            target_type: LP_TARGET_TYPE_LINEAR,
            target_data: first_logical_sector,
            target_source: 0,
        },
        LpMetadataExtent {
            num_sectors: 16, // 8 KiB
            target_type: LP_TARGET_TYPE_LINEAR,
            target_data: first_logical_sector + 16,
            target_source: 0,
        },
    ];
    let mut out = vec![0u8; geom.metadata_max_size as usize];

    // ValidatePartitionGroups fails even on shrink if total group size still exceeds max.
    let over_groups =
        [LpMetadataPartitionGroup { name: fixed_name("g"), flags: 0, maximum_size: 4096 }];
    let over_raw = serialize_slot(&mut hasher, 0, &parts, &exts, &over_groups, &bdevs);
    let over_m = parse_metadata(&geom, &over_raw, &mut hasher).unwrap();
    assert_eq!(
        resize_partition(&over_m, "system_a", 4096, &mut hasher, &mut out),
        Err(LiblpError::InsufficientSpace)
    );
}

#[test]
fn clear_partition_updated_attr_clears_only_updated_flag() {
    let mut hasher = AvbHashOps::default();
    let geom = build_geometry(&mut hasher, 4096, 2, 4096);
    let bdevs = [LpMetadataBlockDevice {
        first_logical_sector: 128,
        alignment: 4096,
        alignment_offset: 0,
        size: 1024 * 1024,
        partition_name: fixed_name("super"),
        flags: 0,
    }];
    let groups =
        [LpMetadataPartitionGroup { name: fixed_name("default"), flags: 0, maximum_size: 0 }];
    let part = |name, attributes| LpMetadataPartition {
        name: fixed_name(name),
        attributes,
        first_extent_index: 0,
        num_extents: 0,
        group_index: 0,
    };
    let ro = LP_PARTITION_ATTR_READONLY;
    let parts = [part("system_a", ro | LP_PARTITION_ATTR_UPDATED), part("vendor_a", ro)];
    let raw = serialize_slot(&mut hasher, 0, &parts, &[], &groups, &bdevs);
    let m = parse_metadata(&geom, &raw, &mut hasher).unwrap();
    let mut builder = MetadataBuilder::from_metadata(&m).unwrap();

    assert!(!builder.clear_partition_updated_attr("vendor_a"), "flag not set");
    assert!(!builder.clear_partition_updated_attr("missing"), "unknown partition");
    assert!(builder.clear_partition_updated_attr("system_a"));
    assert!(!builder.clear_partition_updated_attr("system_a"), "flag already cleared");

    // Only the UPDATED flag changes in the exported table.
    let mut out = vec![0u8; geom.metadata_max_size as usize];
    let written = builder.export(&mut hasher, &mut out).unwrap();
    let reparsed = parse_metadata(&geom, &out[..written], &mut hasher).unwrap();
    assert_eq!({ reparsed.find_partition("system_a").unwrap().attributes }, ro);
    assert_eq!({ reparsed.find_partition("vendor_a").unwrap().attributes }, ro);
}
