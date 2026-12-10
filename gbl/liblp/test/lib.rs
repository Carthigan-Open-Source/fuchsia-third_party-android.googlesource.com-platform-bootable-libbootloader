/*
 * Copyright (C) 2025 The Android Open Source Project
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

//! Test-only builders for synthetic `super` partition metadata, used by the `liblp` unit tests
//! so they don't have to hand-roll the on-disk layout.

use core::mem::size_of;
use liblp::{
    get_backup_geometry_offset, get_backup_metadata_offset, get_primary_geometry_offset,
    get_primary_metadata_offset, get_total_metadata_size, HashOps, LpMetadataBlockDevice,
    LpMetadataExtent, LpMetadataGeometry, LpMetadataHeader, LpMetadataPartition,
    LpMetadataPartitionGroup, LpMetadataTableDescriptor, LP_MAX_NAME_LEN,
    LP_METADATA_GEOMETRY_MAGIC, LP_METADATA_HEADER_MAGIC, LP_METADATA_MAJOR_VERSION,
    LP_METADATA_MINOR_VERSION_MAX,
};
use zerocopy::IntoBytes;

/// Returns the SHA-256 digest of `data` computed with `hasher`.
pub fn sha256(hasher: &mut impl HashOps, data: &[u8]) -> [u8; 32] {
    hasher.sha256_init();
    hasher.sha256_update(data);
    hasher.sha256_final()
}

/// Encodes `name` into the fixed NUL-padded name field used by LP tables.
pub fn fixed_name(name: &str) -> [core::ffi::c_char; LP_MAX_NAME_LEN] {
    let mut out = [0 as core::ffi::c_char; LP_MAX_NAME_LEN];
    out.as_mut_bytes()[..name.len()].copy_from_slice(name.as_bytes());
    out
}

/// Builds a checksummed [`LpMetadataGeometry`].
pub fn build_geometry(
    hasher: &mut impl HashOps,
    max_size: u32,
    slot_count: u32,
    logical_block_size: u32,
) -> LpMetadataGeometry {
    let mut geom = LpMetadataGeometry {
        magic: LP_METADATA_GEOMETRY_MAGIC,
        struct_size: size_of::<LpMetadataGeometry>() as u32,
        checksum: [0u8; 32],
        metadata_max_size: max_size,
        metadata_slot_count: slot_count,
        logical_block_size,
    };
    geom.checksum = sha256(hasher, geom.as_bytes());
    geom
}

/// Serializes a v10.2 metadata slot (header followed by the partition, extent, group, and block
/// device tables) exactly like Android `liblp`'s `SerializeMetadata`.
pub fn serialize_slot(
    hasher: &mut impl HashOps,
    flags: u32,
    partitions: &[LpMetadataPartition],
    extents: &[LpMetadataExtent],
    groups: &[LpMetadataPartitionGroup],
    bdevs: &[LpMetadataBlockDevice],
) -> Vec<u8> {
    let hdr_size = size_of::<LpMetadataHeader>();
    let p_bytes = partitions.as_bytes();
    let e_bytes = extents.as_bytes();
    let g_bytes = groups.as_bytes();
    let d_bytes = bdevs.as_bytes();
    let mut tables = Vec::new();
    tables.extend_from_slice(p_bytes);
    tables.extend_from_slice(e_bytes);
    tables.extend_from_slice(g_bytes);
    tables.extend_from_slice(d_bytes);
    let tables_checksum = sha256(hasher, &tables);

    let mut hdr = LpMetadataHeader {
        magic: LP_METADATA_HEADER_MAGIC,
        major_version: LP_METADATA_MAJOR_VERSION as u16,
        minor_version: LP_METADATA_MINOR_VERSION_MAX as u16,
        header_size: hdr_size as u32,
        header_checksum: [0u8; 32],
        tables_size: tables.len() as u32,
        tables_checksum,
        partitions: LpMetadataTableDescriptor {
            offset: 0,
            num_entries: partitions.len() as u32,
            entry_size: size_of::<LpMetadataPartition>() as u32,
        },
        extents: LpMetadataTableDescriptor {
            offset: p_bytes.len() as u32,
            num_entries: extents.len() as u32,
            entry_size: size_of::<LpMetadataExtent>() as u32,
        },
        groups: LpMetadataTableDescriptor {
            offset: (p_bytes.len() + e_bytes.len()) as u32,
            num_entries: groups.len() as u32,
            entry_size: size_of::<LpMetadataPartitionGroup>() as u32,
        },
        block_devices: LpMetadataTableDescriptor {
            offset: (p_bytes.len() + e_bytes.len() + g_bytes.len()) as u32,
            num_entries: bdevs.len() as u32,
            entry_size: size_of::<LpMetadataBlockDevice>() as u32,
        },
        flags,
        reserved: [0u8; 124],
    };
    hdr.header_checksum = sha256(hasher, &hdr.as_bytes()[..hdr_size]);
    let mut slot = Vec::with_capacity(hdr_size + tables.len());
    slot.extend_from_slice(&hdr.as_bytes()[..hdr_size]);
    slot.extend_from_slice(&tables);
    slot
}

/// Writes both geometry copies of `geom` into a buffer starting at byte 0 of `super`.
pub fn write_geometry(super_buf: &mut [u8], geom: &LpMetadataGeometry) {
    let p_geom = get_primary_geometry_offset();
    let b_geom = get_backup_geometry_offset();
    super_buf[p_geom..p_geom + size_of::<LpMetadataGeometry>()].copy_from_slice(geom.as_bytes());
    super_buf[b_geom..b_geom + size_of::<LpMetadataGeometry>()].copy_from_slice(geom.as_bytes());
}

/// Writes `data` into both the primary and backup copy of metadata slot `slot`, zero-filling the
/// rest of each `metadata_max_size` slot.
pub fn write_slot(super_buf: &mut [u8], geom: &LpMetadataGeometry, slot: u32, data: &[u8]) {
    let p_off = get_primary_metadata_offset(geom, slot).unwrap();
    let b_off = get_backup_metadata_offset(geom, slot).unwrap();
    let max_sz = geom.metadata_max_size as usize;
    super_buf[p_off..p_off + max_sz].fill(0);
    super_buf[p_off..p_off + data.len()].copy_from_slice(data);
    super_buf[b_off..b_off + max_sz].fill(0);
    super_buf[b_off..b_off + data.len()].copy_from_slice(data);
}

/// Allocates a zeroed buffer covering the whole metadata region described by `geom` with both
/// geometry copies written.
pub fn make_super_prefix(geom: &LpMetadataGeometry) -> Vec<u8> {
    let total =
        get_total_metadata_size(geom.metadata_max_size, geom.metadata_slot_count).unwrap() as usize;
    let mut buf = vec![0u8; total];
    write_geometry(&mut buf, geom);
    buf
}
