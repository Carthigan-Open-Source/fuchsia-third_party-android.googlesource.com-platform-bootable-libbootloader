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

//! Tests for `MetadataBuilder` partition resizing and free-space allocation.

use crate::{resize_partition, AvbHashOps};
use liblp::{
    parse_metadata, BlockDeviceInfo, LiblpError, LpMetadataBlockDevice, LpMetadataExtent,
    LpMetadataPartition, LpMetadataPartitionGroup, MetadataBuilder,
    LP_HEADER_FLAG_VIRTUAL_AB_DEVICE, LP_PARTITION_ATTR_READONLY, LP_PARTITION_ATTR_UPDATED,
    LP_TARGET_TYPE_LINEAR, LP_TARGET_TYPE_ZERO, SUPER_PARTITION_NAME,
};
use liblp_testutils::{build_geometry, fixed_name, serialize_slot};

#[test]
fn resize_partition_shrink_grow_coalesce_and_fragmented() {
    let mut hasher = AvbHashOps::default();
    let geom = build_geometry(&mut hasher, 8192, 2, 4096);
    let first_logical_sector = 256u64; // 128 KiB, aligned to 64 KiB alignment (128 sectors)
    let bdevs = [LpMetadataBlockDevice {
        first_logical_sector,
        alignment: 64 * 1024, // 128 sectors
        alignment_offset: 0,
        size: 1024 * 1024, // 2048 sectors (1 MiB)
        partition_name: fixed_name("super"),
        flags: 0,
    }];
    let groups = [LpMetadataPartitionGroup {
        name: fixed_name("qti_dynamic_partitions_a"),
        flags: 0,
        maximum_size: 768 * 1024,
    }];
    // Layout:
    // system_a occupies [256, 320) = 64 sectors (32 KiB, ends mid 64 KiB alignment block!)
    // vendor_a occupies [512, 640) = 128 sectors (64 KiB, leaving gap [320, 512) and [640, 2048))
    // product_a occupies 0 extents
    let parts = [
        LpMetadataPartition {
            name: fixed_name("system_a"),
            attributes: LP_PARTITION_ATTR_READONLY | LP_PARTITION_ATTR_UPDATED,
            first_extent_index: 0,
            num_extents: 1,
            group_index: 0,
        },
        LpMetadataPartition {
            name: fixed_name("vendor_a"),
            attributes: LP_PARTITION_ATTR_READONLY | LP_PARTITION_ATTR_UPDATED,
            first_extent_index: 1,
            num_extents: 1,
            group_index: 0,
        },
        LpMetadataPartition {
            name: fixed_name("product_a"),
            attributes: LP_PARTITION_ATTR_READONLY,
            first_extent_index: 2,
            num_extents: 0,
            group_index: 0,
        },
    ];
    let exts = [
        LpMetadataExtent {
            num_sectors: 64,
            target_type: LP_TARGET_TYPE_LINEAR,
            target_data: 256,
            target_source: 0,
        },
        LpMetadataExtent {
            num_sectors: 128,
            target_type: LP_TARGET_TYPE_LINEAR,
            target_data: 512,
            target_source: 0,
        },
    ];
    let raw = serialize_slot(
        &mut hasher,
        LP_HEADER_FLAG_VIRTUAL_AB_DEVICE,
        &parts,
        &exts,
        &groups,
        &bdevs,
    );
    let m = parse_metadata(&geom, &raw, &mut hasher).unwrap();

    // 1. Grow `system_a` from 32 KiB to 256 KiB (512 sectors):
    //    - ExtendFinalExtent claims [320, 384) (64 sectors) coalesced with [256, 320)
    //    - Free region [384, 512) (128 sectors) coalesces into [256, 512) (256 sectors = 128 KiB)
    //    - Free region [640, 2048) supplies remaining 256 sectors at [640, 896)
    //    -> Total: 2 fragmented linear extents `[256, 512)` and `[640, 896)`!
    let mut out1 = vec![0u8; geom.metadata_max_size as usize];
    resize_partition(&m, "system_a", 256 * 1024 - 100, &mut hasher, &mut out1)
        .expect("non-block-aligned grow should align up to 256 KiB and fragment cleanly");
    let m1 = parse_metadata(&geom, &out1, &mut hasher).unwrap();
    let sys1 = m1.find_partition("system_a").unwrap();
    let sys1_attrs = sys1.attributes;
    assert_eq!(
        sys1_attrs & LP_PARTITION_ATTR_UPDATED,
        0,
        "resizing system_a must clear LP_PARTITION_ATTR_UPDATED"
    );
    let ven1 = m1.find_partition("vendor_a").unwrap();
    let ven1_attrs = ven1.attributes;
    assert_ne!(
        ven1_attrs & LP_PARTITION_ATTR_UPDATED,
        0,
        "other partitions must preserve LP_PARTITION_ATTR_UPDATED"
    );
    assert_eq!(
        m1.partition_size(sys1).unwrap(),
        256 * 1024,
        "system_a size must align up to 256 KiB"
    );
    let sys1_exts = m1.partition_extents(sys1).unwrap();
    assert_eq!(sys1_exts.len(), 2, "system_a should coalesce tail + gap into 2 extents");
    let e0 = (sys1_exts[0].target_data, sys1_exts[0].num_sectors);
    let e1 = (sys1_exts[1].target_data, sys1_exts[1].num_sectors);
    assert_eq!(e0, (256, 256), "first coalesced extent must cover [256, 512)");
    assert_eq!(e1, (640, 256), "second extent must start after vendor_a at [640, 896)");
    let ven1_exts = m1.partition_extents(ven1).unwrap();
    let ven_e0 = (ven1_exts[0].target_data, ven1_exts[0].num_sectors);
    assert_eq!(ven_e0, (512, 128), "vendor_a extents must stay untouched");

    // 2. Grow 0-extent `product_a` to 64 KiB; `ExtendFinalExtent` skips `system_a`'s unaligned
    //    896? Note 896 = 7 * 128 IS aligned, so `product_a` gets `[896, 1024)`.
    let mut out2 = vec![0u8; geom.metadata_max_size as usize];
    resize_partition(&m1, "product_a", 64 * 1024, &mut hasher, &mut out2)
        .expect("growing 0-extent product_a must succeed");
    let m2 = parse_metadata(&geom, &out2, &mut hasher).unwrap();
    let prod2 = m2.find_partition("product_a").unwrap();
    assert_eq!(m2.partition_size(prod2).unwrap(), 64 * 1024, "product_a must be 64 KiB");
    let prod2_ext = m2.partition_extents(prod2).unwrap();
    let p_e0 = (prod2_ext[0].target_data, prod2_ext[0].num_sectors);
    assert_eq!(p_e0, (896, 128), "product_a must allocate [896, 1024)");

    // 3. Shrink fragmented `system_a` down to 160 KiB (320 sectors -> [256, 512) + [640, 704)).
    let mut out3 = vec![0u8; geom.metadata_max_size as usize];
    resize_partition(&m2, "system_a", 160 * 1024, &mut hasher, &mut out3)
        .expect("partial shrink across multi-extent must succeed");
    let m3 = parse_metadata(&geom, &out3, &mut hasher).unwrap();
    let sys3 = m3.find_partition("system_a").unwrap();
    assert_eq!(m3.partition_size(sys3).unwrap(), 160 * 1024, "system_a shrunk to 160 KiB");
    let sys3_exts = m3.partition_extents(sys3).unwrap();
    assert_eq!(sys3_exts.len(), 2, "system_a still has 2 extents");
    let s3_e1 = (sys3_exts[1].target_data, sys3_exts[1].num_sectors);
    assert_eq!(s3_e1, (640, 64), "second extent trimmed to 64 sectors");

    // 4. Shrink `system_a` to 0 bytes -> 0 extents.
    let mut out4 = vec![0u8; geom.metadata_max_size as usize];
    resize_partition(&m3, "system_a", 0, &mut hasher, &mut out4)
        .expect("shrinking to 0 must succeed");
    let m4 = parse_metadata(&geom, &out4, &mut hasher).unwrap();
    let sys4 = m4.find_partition("system_a").unwrap();
    assert_eq!(m4.partition_size(sys4).unwrap(), 0, "system_a shrunk to 0 bytes");
    assert!(m4.partition_extents(sys4).unwrap().is_empty(), "0-byte partition has 0 extents");

    // 5. Enforcing group `maximum_size` (768 KiB; vendor_a + product_a = 128 KiB -> >640 KiB fails).
    assert_eq!(
        resize_partition(&m4, "system_a", 644 * 1024, &mut hasher, &mut out1),
        Err(LiblpError::InsufficientSpace),
        "exceeding group maximum_size must fail with InsufficientSpace"
    );

    // 6. Missing partition returns NotFound.
    assert_eq!(
        resize_partition(&m4, "nonexistent", 4096, &mut hasher, &mut out1),
        Err(LiblpError::NotFound),
        "unknown partition must fail with NotFound"
    );
}

#[test]
fn resize_partition_rejects_disk_exhaustion() {
    let mut hasher = AvbHashOps::default();
    let geom = build_geometry(&mut hasher, 4096, 1, 4096);
    let first_logical_sector = 64u64;
    let bdevs = [LpMetadataBlockDevice {
        first_logical_sector,
        alignment: 4096,
        alignment_offset: 0,
        size: 128 * 1024, // 256 sectors -> 96 KiB usable
        partition_name: fixed_name("super"),
        flags: 0,
    }];
    let groups =
        [LpMetadataPartitionGroup { name: fixed_name("default"), flags: 0, maximum_size: 0 }];
    let parts = [LpMetadataPartition {
        name: fixed_name("p_zero"),
        attributes: LP_PARTITION_ATTR_READONLY,
        first_extent_index: 0,
        num_extents: 1,
        group_index: 0,
    }];
    let exts = [LpMetadataExtent {
        num_sectors: 16, // 8 KiB ZERO extent (0 bytes on disk)
        target_type: LP_TARGET_TYPE_ZERO,
        target_data: 0,
        target_source: 0,
    }];
    let raw = serialize_slot(&mut hasher, 0, &parts, &exts, &groups, &bdevs);
    let m = parse_metadata(&geom, &raw, &mut hasher).unwrap();

    let mut out = vec![0u8; geom.metadata_max_size as usize];
    // Requesting > 96 KiB linear expansion beyond 8 KiB zero extent (total > 104 KiB) fails.
    assert_eq!(
        resize_partition(&m, "p_zero", 108 * 1024, &mut hasher, &mut out),
        Err(LiblpError::InsufficientSpace),
        "exceeding physical super sectors must fail with InsufficientSpace"
    );
    // Requesting 104 KiB (8 KiB zero + 96 KiB linear) fits exactly.
    resize_partition(&m, "p_zero", 104 * 1024, &mut hasher, &mut out)
        .expect("exact remaining free space must succeed");
}

#[test]
fn resize_partition_failed_grow_leaves_builder_untouched() {
    let mut hasher = AvbHashOps::default();
    let geom = build_geometry(&mut hasher, 4096, 1, 4096);
    let bdevs = [LpMetadataBlockDevice {
        first_logical_sector: 64,
        alignment: 4096,
        alignment_offset: 0,
        size: 128 * 1024, // Sectors [64, 256) hold data.
        partition_name: fixed_name("super"),
        flags: 0,
    }];
    let groups =
        [LpMetadataPartitionGroup { name: fixed_name("default"), flags: 0, maximum_size: 0 }];
    let attrs = LP_PARTITION_ATTR_READONLY | LP_PARTITION_ATTR_UPDATED;
    let part = |name, first_extent_index| LpMetadataPartition {
        name: fixed_name(name),
        attributes: attrs,
        first_extent_index,
        num_extents: 1,
        group_index: 0,
    };
    let parts = [part("system_a", 0), part("vendor_a", 1)];
    let linear = |target_data, num_sectors| LpMetadataExtent {
        num_sectors,
        target_type: LP_TARGET_TYPE_LINEAR,
        target_data,
        target_source: 0,
    };
    // system_a's tail can grow into [80, 128), but the free space left after that ([192, 256))
    // can't hold the rest of the 60 KiB of growth.
    let exts = [linear(64, 16), linear(128, 64)];
    let raw = serialize_slot(&mut hasher, 0, &parts, &exts, &groups, &bdevs);
    let m = parse_metadata(&geom, &raw, &mut hasher).unwrap();
    let mut builder = MetadataBuilder::from_metadata(&m).unwrap();
    assert_eq!(builder.resize_partition("system_a", 68 * 1024), Err(LiblpError::InsufficientSpace));

    let mut out = vec![0u8; geom.metadata_max_size as usize];
    let written = builder.export(&mut hasher, &mut out).unwrap();
    let after = parse_metadata(&geom, &out[..written], &mut hasher).unwrap();
    let sys = after.find_partition("system_a").unwrap();
    assert_eq!({ sys.attributes }, attrs, "a failed grow must keep LP_PARTITION_ATTR_UPDATED");
    let sys_exts = after.partition_extents(sys).unwrap();
    assert_eq!(sys_exts.len(), 1);
    assert_eq!(({ sys_exts[0].target_data }, { sys_exts[0].num_sectors }), (64, 16));
}

#[test]
fn resize_partition_ignores_alignment_offset_matching_aosp_metadata_builder() {
    let mut hasher = AvbHashOps::default();
    // 1. Mirror AOSP `BuilderTest.InternalPartitionAlignment`: `alignment = 786432` (1536
    //    sectors), non-zero `alignment_offset = 753664` (1472 sectors), `first_logical_sector
    //    = 1536`, `size = 2 * 786432` (3072 sectors). `AlignSector(1536)` must stay at 1536 so
    //    growing to the full 768 KiB allocatable region succeeds.
    let geom = build_geometry(&mut hasher, 4096, 1, 4096);
    let bdevs_aosp = [LpMetadataBlockDevice {
        first_logical_sector: 1536,
        alignment: 786432,
        alignment_offset: 753664,
        size: 2 * 786432,
        partition_name: fixed_name("super"),
        flags: 0,
    }];
    let groups =
        [LpMetadataPartitionGroup { name: fixed_name("default"), flags: 0, maximum_size: 0 }];
    let parts_aosp = [LpMetadataPartition {
        name: fixed_name("system_a"),
        attributes: LP_PARTITION_ATTR_READONLY,
        first_extent_index: 0,
        num_extents: 0,
        group_index: 0,
    }];
    let raw_aosp = serialize_slot(&mut hasher, 0, &parts_aosp, &[], &groups, &bdevs_aosp);
    let m_aosp = parse_metadata(&geom, &raw_aosp, &mut hasher).unwrap();
    let mut out = vec![0u8; geom.metadata_max_size as usize];
    let written = resize_partition(&m_aosp, "system_a", 786432, &mut hasher, &mut out)
        .expect("non-zero alignment_offset must not strand aligned space at first_logical_sector");
    let reparsed = parse_metadata(&geom, &out[..written], &mut hasher).unwrap();
    let exts = reparsed.partition_extents(reparsed.find_partition("system_a").unwrap()).unwrap();
    assert_eq!(exts.len(), 1);
    let e0 = (exts[0].target_data, exts[0].num_sectors);
    assert_eq!(e0, (1536, 1536));

    // 2. Non-block-multiple `alignment_offset = 512` (1 sector) and sub-block `alignment =
    //    1024` (2 sectors < logical_block_size = 4096 = 8 sectors) must never produce extents
    //    whose sector counts are not multiples of `sectors_per_block` (8).
    let bdevs_odd = [LpMetadataBlockDevice {
        first_logical_sector: 64,
        alignment: 1024,
        alignment_offset: 512,
        size: 120 * 512,
        partition_name: fixed_name("super"),
        flags: 0,
    }];
    let parts_odd = [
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
    let exts_odd = [
        LpMetadataExtent {
            num_sectors: 8,
            target_type: LP_TARGET_TYPE_LINEAR,
            target_data: 64,
            target_source: 0,
        },
        LpMetadataExtent {
            num_sectors: 8,
            target_type: LP_TARGET_TYPE_LINEAR,
            target_data: 80,
            target_source: 0,
        },
    ];
    let raw_odd = serialize_slot(&mut hasher, 0, &parts_odd, &exts_odd, &groups, &bdevs_odd);
    let m_odd = parse_metadata(&geom, &raw_odd, &mut hasher).unwrap();
    let w_odd = resize_partition(&m_odd, "system_a", 16384, &mut hasher, &mut out).unwrap();
    let r_odd = parse_metadata(&geom, &out[..w_odd], &mut hasher).unwrap();
    let sys_odd = r_odd.partition_extents(r_odd.find_partition("system_a").unwrap()).unwrap();
    for ext in sys_odd.iter() {
        let n = ext.num_sectors;
        assert_eq!(n % 8, 0, "every allocated extent must be a multiple of logical_block_size");
    }
}

#[test]
fn resize_partition_rejects_invalid_block_size_and_clamps_tail_to_bdev_end() {
    let mut hasher = AvbHashOps::default();
    let bdevs = [LpMetadataBlockDevice {
        first_logical_sector: 2048,
        alignment: 1024 * 1024, // 1 MiB alignment
        alignment_offset: 0,
        // Slightly non-1MiB-aligned end (2 MiB - 4 KiB) to test tail clamping.
        size: 2 * 1024 * 1024 - 4096,
        partition_name: fixed_name("super"),
        flags: 0,
    }];
    let groups =
        [LpMetadataPartitionGroup { name: fixed_name("default"), flags: 0, maximum_size: 0 }];
    let parts = [LpMetadataPartition {
        name: fixed_name("system_a"),
        attributes: LP_PARTITION_ATTR_UPDATED,
        first_extent_index: 0,
        num_extents: 1,
        group_index: 0,
    }];
    let exts = [LpMetadataExtent {
        num_sectors: 8,
        target_type: LP_TARGET_TYPE_LINEAR,
        target_data: 4080, // Ends at the device end (4088).
        target_source: 0,
    }];

    // 1. Shrink and grow with logical_block_size == 0 or a non-512-multiple must fail.
    for bad_lbs in [0u32, 600] {
        let bad_geom = build_geometry(&mut hasher, 65536, 2, bad_lbs);
        let raw_bad = serialize_slot(&mut hasher, 0, &parts, &exts, &groups, &bdevs);
        let m_bad = parse_metadata(&bad_geom, &raw_bad, &mut hasher).unwrap();
        let mut out = vec![0u8; 65536];
        assert_eq!(
            resize_partition(&m_bad, "system_a", 0, &mut hasher, &mut out),
            Err(LiblpError::InvalidHeader)
        );
        assert_eq!(
            resize_partition(&m_bad, "system_a", 8192, &mut hasher, &mut out),
            Err(LiblpError::InvalidHeader)
        );
    }

    // 2. ExtendFinalExtent clamps to bdev end without producing an out-of-bounds extent,
    //    allocating the growth from the free region starting at first_logical_sector (2048).
    let geom = build_geometry(&mut hasher, 65536, 2, 4096);
    let raw = serialize_slot(&mut hasher, 0, &parts, &exts, &groups, &bdevs);
    let m = parse_metadata(&geom, &raw, &mut hasher).unwrap();
    let mut out = vec![0u8; 65536];
    let w = resize_partition(&m, "system_a", 16384, &mut hasher, &mut out).unwrap();
    let resized = parse_metadata(&geom, &out[..w], &mut hasher).unwrap();
    let sys = resized.find_partition("system_a").unwrap();
    assert_eq!(resized.partition_size(sys).unwrap(), 16384);
    assert_eq!(sys.attributes & LP_PARTITION_ATTR_UPDATED, 0);
}

#[test]
fn resize_partition_rejects_growing_unaligned_partition() {
    let mut hasher = AvbHashOps::default();
    let geom = build_geometry(&mut hasher, 8192, 2, 4096);
    let bdevs = [LpMetadataBlockDevice {
        first_logical_sector: 256,
        alignment: 64 * 1024,
        alignment_offset: 0,
        size: 1024 * 1024,
        partition_name: fixed_name(SUPER_PARTITION_NAME),
        flags: 0,
    }];
    let groups =
        [LpMetadataPartitionGroup { name: fixed_name("default"), flags: 0, maximum_size: 0 }];
    let parts = [LpMetadataPartition {
        name: fixed_name("system_a"),
        attributes: LP_PARTITION_ATTR_READONLY | LP_PARTITION_ATTR_UPDATED,
        first_extent_index: 0,
        num_extents: 1,
        group_index: 0,
    }];
    // 4 sectors (2 KiB) is not a multiple of logical_block_size (4 KiB = 8 sectors).
    let exts = [LpMetadataExtent {
        num_sectors: 4,
        target_type: LP_TARGET_TYPE_LINEAR,
        target_data: 256,
        target_source: 0,
    }];
    let raw = serialize_slot(&mut hasher, 0, &parts, &exts, &groups, &bdevs);
    let m = parse_metadata(&geom, &raw, &mut hasher).unwrap();
    let mut builder = MetadataBuilder::from_metadata(&m).unwrap();

    assert_eq!(builder.resize_partition("system_a", 8192), Err(LiblpError::InvalidTable));

    // Failed growth leaves the existing extent and attributes untouched.
    let mut out = vec![0u8; 8192];
    let w = builder.export(&mut hasher, &mut out).unwrap();
    let exported = parse_metadata(&geom, &out[..w], &mut hasher).unwrap();
    let sys = exported.find_partition("system_a").unwrap();
    assert_eq!(exported.partition_size(sys).unwrap(), 4 * 512);
    assert_ne!(sys.attributes & LP_PARTITION_ATTR_UPDATED, 0);
}

#[test]
fn extend_final_extent_clamps_to_occupied_and_rounds_to_block() {
    let mut hasher = AvbHashOps::default();
    // alignment = 64 KiB (128 sectors), logical_block_size = 4 KiB (8 sectors).
    let geom = build_geometry(&mut hasher, 8192, 2, 4096);
    let bdevs = [LpMetadataBlockDevice {
        first_logical_sector: 256,
        alignment: 64 * 1024,
        alignment_offset: 0,
        size: 1024 * 1024,
        partition_name: fixed_name(SUPER_PARTITION_NAME),
        flags: 0,
    }];
    let groups =
        [LpMetadataPartitionGroup { name: fixed_name("default"), flags: 0, maximum_size: 0 }];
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
    let system_ext = LpMetadataExtent {
        num_sectors: 16,
        target_type: LP_TARGET_TYPE_LINEAR,
        target_data: 256,
        target_source: 0,
    };
    let sys_extents = |vendor_start: u64, out: &mut [u8], hasher: &mut AvbHashOps| {
        let exts = [
            system_ext,
            LpMetadataExtent { num_sectors: 92, target_data: vendor_start, ..system_ext },
        ];
        let raw = serialize_slot(hasher, 0, &parts, &exts, &groups, &bdevs);
        let m = parse_metadata(&geom, &raw, hasher).unwrap();
        // Grow system_a from 8 KiB (16 sectors) to 24 KiB (48 sectors): needs 32 sectors.
        let w = resize_partition(&m, "system_a", 24 * 1024, hasher, out).unwrap();
        let resized = parse_metadata(&geom, &out[..w], hasher).unwrap();
        let sys = resized.find_partition("system_a").unwrap();
        resized
            .partition_extents(sys)
            .unwrap()
            .iter()
            .map(|e| (e.target_data, e.num_sectors))
            .collect::<Vec<_>>()
    };
    let mut out = vec![0u8; 65536];

    // 1. The gap before the next aligned sector (384) is free: the final extent grows in place.
    assert_eq!(sys_extents(384, &mut out, &mut hasher), [(256, 48)]);

    // 2. vendor_a starts at 292 (20 sectors past 272): final extent clamps to 292 and rounds
    //    down to 8-sector blocks (+16 sectors -> [256, 288)), remaining 16 sectors at 384.
    assert_eq!(sys_extents(292, &mut out, &mut hasher), [(256, 32), (384, 16)]);

    // 3. Non-block-aligned bdev end (4 sectors past extent_end, less than 1 logical block):
    //    must NOT extend by a fractional logical block; allocates full block from free space.
    let unaligned_bdevs = [LpMetadataBlockDevice {
        first_logical_sector: 128,
        alignment: 64 * 1024,
        alignment_offset: 0,
        size: 268 * 512,
        partition_name: fixed_name(SUPER_PARTITION_NAME),
        flags: 0,
    }];
    let end_ext = [LpMetadataExtent { num_sectors: 8, target_data: 256, ..system_ext }];
    let raw = serialize_slot(&mut hasher, 0, &parts[..1], &end_ext, &groups, &unaligned_bdevs);
    let m = parse_metadata(&geom, &raw, &mut hasher).unwrap();
    let w = resize_partition(&m, "system_a", 8192, &mut hasher, &mut out).unwrap();
    let resized = parse_metadata(&geom, &out[..w], &mut hasher).unwrap();
    let sys = resized.find_partition("system_a").unwrap();
    let sys_exts: Vec<_> = resized
        .partition_extents(sys)
        .unwrap()
        .iter()
        .map(|e| (e.target_data, e.num_sectors))
        .collect();
    assert_eq!(sys_exts, [(256, 8), (128, 8)]);

    // 4. An alignment smaller than logical_block_size (1.5 KiB) rounds the tail extension down
    //    to whole logical blocks (0 sectors here) and allocates the next block cleanly.
    let odd_align =
        [LpMetadataBlockDevice { first_logical_sector: 258, alignment: 1536, ..bdevs[0] }];
    let ext = [LpMetadataExtent { num_sectors: 8, target_data: 258, ..system_ext }];
    let raw = serialize_slot(&mut hasher, 0, &parts[..1], &ext, &groups, &odd_align);
    let m = parse_metadata(&geom, &raw, &mut hasher).unwrap();
    let w = resize_partition(&m, "system_a", 8192, &mut hasher, &mut out).unwrap();
    let resized = parse_metadata(&geom, &out[..w], &mut hasher).unwrap();
    let sys = resized.find_partition("system_a").unwrap();
    assert_eq!(resized.partition_size(sys).unwrap(), 8192);
}

#[test]
fn update_block_device_info_refreshes_alignment_used_by_resize() {
    let mut hasher = AvbHashOps::default();
    let geom = build_geometry(&mut hasher, 8192, 2, 4096);
    let bdevs = [LpMetadataBlockDevice {
        first_logical_sector: 2048,
        alignment: 1024 * 1024,
        alignment_offset: 0,
        size: 64 * 1024 * 1024,
        partition_name: fixed_name(SUPER_PARTITION_NAME),
        flags: 0,
    }];
    let groups =
        [LpMetadataPartitionGroup { name: fixed_name("default"), flags: 0, maximum_size: 0 }];
    let part = |name: &str, num_extents: u32| LpMetadataPartition {
        name: fixed_name(name),
        attributes: LP_PARTITION_ATTR_READONLY,
        first_extent_index: 0,
        num_extents,
        group_index: 0,
    };
    let parts = [part("system_a", 1), part("vendor_a", 0)];
    let exts = [LpMetadataExtent {
        num_sectors: 8,
        target_type: LP_TARGET_TYPE_LINEAR,
        target_data: 2048,
        target_source: 0,
    }];
    let mut out = vec![0u8; 8192];
    let extents_of = |out: &[u8], name: &str, hasher: &mut AvbHashOps| {
        let m = parse_metadata(&geom, out, hasher).unwrap();
        let p = m.find_partition(name).unwrap();
        m.partition_extents(p)
            .unwrap()
            .iter()
            .map(|e| (e.target_data, e.num_sectors))
            .collect::<Vec<_>>()
    };
    let raw = serialize_slot(&mut hasher, 0, &parts, &exts, &groups, &bdevs);
    let m = parse_metadata(&geom, &raw, &mut hasher).unwrap();

    // `UpdateBlockDeviceInfo`: a size mismatch, an incompatible logical block size, or a missing
    // block device leaves the block devices untouched, so resize keeps the stored 1 MiB alignment.
    let info = BlockDeviceInfo {
        size: 64 * 1024 * 1024,
        alignment: 4096,
        alignment_offset: 0,
        logical_block_size: 4096,
    };
    let mut b = MetadataBuilder::from_metadata(&m).unwrap();
    assert!(!b.update_block_device_info(0, &BlockDeviceInfo { size: 1, ..info }));
    assert!(!b.update_block_device_info(0, &BlockDeviceInfo { logical_block_size: 3072, ..info }));
    assert!(!b.update_block_device_info(1, &info));
    b.resize_partition("vendor_a", 4096).unwrap();
    let w = b.export(&mut hasher, &mut out).unwrap();
    assert_eq!(extents_of(&out[..w], "vendor_a", &mut hasher), [(4096, 8)]);

    // Otherwise the new alignment replaces the stored one and resize uses it.
    let mut b = MetadataBuilder::from_metadata(&m).unwrap();
    assert!(b.update_block_device_info(0, &info));
    b.resize_partition("vendor_a", 4096).unwrap();
    let w = b.export(&mut hasher, &mut out).unwrap();
    let exported = parse_metadata(&geom, &out[..w], &mut hasher).unwrap();
    assert_eq!({ exported.block_devices[0].alignment }, 4096);
    assert_eq!(extents_of(&out[..w], "vendor_a", &mut hasher), [(2056, 8)]);

    // A zero alignment keeps the stored one, while a non-zero alignment offset replaces it.
    let mut b = MetadataBuilder::from_metadata(&m).unwrap();
    assert!(b.update_block_device_info(
        0,
        &BlockDeviceInfo { alignment: 0, alignment_offset: 512, ..info }
    ));
    let w = b.export(&mut hasher, &mut out).unwrap();
    let exported = parse_metadata(&geom, &out[..w], &mut hasher).unwrap();
    assert_eq!({ exported.block_devices[0].alignment }, 1024 * 1024);
    assert_eq!({ exported.block_devices[0].alignment_offset }, 512);
}

#[test]
fn resize_partition_places_b_partitions_in_second_half_of_super_on_ab_devices() {
    let mut hasher = AvbHashOps::default();
    let geom = build_geometry(&mut hasher, 8192, 2, 4096);
    let bdevs = [LpMetadataBlockDevice {
        first_logical_sector: 2048,
        alignment: 1024 * 1024,
        alignment_offset: 0,
        size: 64 * 1024 * 1024, // 131072 sectors
        partition_name: fixed_name(SUPER_PARTITION_NAME),
        flags: 0,
    }];
    let groups =
        [LpMetadataPartitionGroup { name: fixed_name("default"), flags: 0, maximum_size: 0 }];
    let part = |name: &str| LpMetadataPartition {
        name: fixed_name(name),
        attributes: 0,
        first_extent_index: 0,
        num_extents: 0,
        group_index: 0,
    };
    let parts = [part("vendor_b"), part("odm_a")];
    let mut out = vec![0u8; 8192];
    let extents_of = |out: &[u8], name: &str, hasher: &mut AvbHashOps| {
        let m = parse_metadata(&geom, out, hasher).unwrap();
        let p = m.find_partition(name).unwrap();
        m.partition_extents(p)
            .unwrap()
            .iter()
            .map(|e| (e.target_data, e.num_sectors))
            .collect::<Vec<_>>()
    };
    let raw = serialize_slot(&mut hasher, 0, &parts, &[], &groups, &bdevs);
    let m = parse_metadata(&geom, &raw, &mut hasher).unwrap();

    // `PrioritizeSecondHalfOfSuper`: on a non-Virtual-A/B A/B device, `_b` partitions are
    // allocated from the second half of `super` (midpoint 2048 + (131072 - 2048) / 2, aligned up
    // to 1 MiB), while `_a` partitions keep using the first free space.
    let mut b = MetadataBuilder::from_metadata(&m).unwrap();
    b.set_is_ab_device(true);
    b.resize_partition("vendor_b", 4096).unwrap();
    b.resize_partition("odm_a", 4096).unwrap();
    let w = b.export(&mut hasher, &mut out).unwrap();
    assert_eq!(extents_of(&out[..w], "vendor_b", &mut hasher), [(67584, 8)]);
    assert_eq!(extents_of(&out[..w], "odm_a", &mut hasher), [(2048, 8)]);

    // Not on Virtual A/B devices, or on non-A/B devices.
    let raw_vab =
        serialize_slot(&mut hasher, LP_HEADER_FLAG_VIRTUAL_AB_DEVICE, &parts, &[], &groups, &bdevs);
    let m_vab = parse_metadata(&geom, &raw_vab, &mut hasher).unwrap();
    for (meta, is_ab) in [(&m_vab, true), (&m, false)] {
        let mut b = MetadataBuilder::from_metadata(meta).unwrap();
        b.set_is_ab_device(is_ab);
        b.resize_partition("vendor_b", 4096).unwrap();
        let w = b.export(&mut hasher, &mut out).unwrap();
        assert_eq!(extents_of(&out[..w], "vendor_b", &mut hasher), [(2048, 8)]);
    }
}
