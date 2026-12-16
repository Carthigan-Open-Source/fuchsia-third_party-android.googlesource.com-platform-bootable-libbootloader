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

//! Single serialization and write-time validation path for `MetadataBuilder`.

use alloc::vec::Vec;
use core::mem::size_of;
use zerocopy::IntoBytes;

use crate::{
    builder::{MetadataBuilder, PartitionEntry},
    sha256_bytes,
    validation::{
        push_linear_extent_intervals, validate_block_device_sizes,
        validate_disjoint_device_intervals, validate_geometry_limits, validate_metadata_region_fit,
        validate_no_slot_suffixed_block_devices, DeviceSectorRange,
    },
    HashOps, LiblpError, LpMetadataBlockDevice, LpMetadataExtent, LpMetadataHeader,
    LpMetadataPartition, LpMetadataPartitionGroup, LpMetadataTableDescriptor,
    LP_METADATA_HEADER_MAGIC, LP_METADATA_MAJOR_VERSION, LP_METADATA_MINOR_VERSION_MAX,
    LP_PARTITION_ATTRIBUTE_MASK, LP_TARGET_TYPE_LINEAR, LP_TARGET_TYPE_ZERO, SECTOR_BYTES,
};

/// Table byte offsets (relative to the start of the tables), table sizes, and total serialized
/// slot size produced by [`write_tables`].
struct WrittenTables {
    exts_offset: usize,
    groups_offset: usize,
    bdevs_offset: usize,
    tables_size: usize,
    total_size: usize,
}

/// Validates geometry, block device flags/sizes, and metadata-region fit before flattening.
fn validate_layout(builder: &MetadataBuilder) -> Result<(), LiblpError> {
    validate_geometry_limits(&builder.geometry)?;
    let super_bdev = builder.block_devices.first().ok_or(LiblpError::InvalidTable)?;
    validate_no_slot_suffixed_block_devices(&builder.block_devices)?;
    validate_metadata_region_fit(&builder.geometry, super_bdev)?;
    validate_block_device_sizes(&builder.block_devices)
}

/// Appends a linear extent to `flat_extents`, coalescing it with the preceding extent of the same
/// partition (`flat_extents[first_idx..]`) when they are contiguous on the same backing device.
fn coalesce_or_push_linear_extent(
    flat_extents: &mut Vec<LpMetadataExtent>,
    first_idx: usize,
    ext: &LpMetadataExtent,
) -> Result<(), LiblpError> {
    if flat_extents.len() > first_idx {
        if let Some(prev) = flat_extents.last_mut() {
            if prev.target_type == LP_TARGET_TYPE_LINEAR
                && prev.target_source == ext.target_source
                && prev.target_data.checked_add(prev.num_sectors) == Some(ext.target_data)
            {
                if let Some(sum) = prev.num_sectors.checked_add(ext.num_sectors) {
                    prev.num_sectors = sum;
                    return Ok(());
                }
            }
        }
    }
    flat_extents.try_reserve(1).map_err(|_| LiblpError::OutOfMemory)?;
    flat_extents.push(*ext);
    Ok(())
}

/// Enforces `ValidatePartitionGroups` on export (even on shrink).
fn validate_group_quotas(
    groups: &[LpMetadataPartitionGroup],
    group_used: &[u64],
) -> Result<(), LiblpError> {
    for (g_idx, group) in groups.iter().enumerate() {
        if group.maximum_size > 0 && group_used[g_idx] > group.maximum_size {
            return Err(LiblpError::InsufficientSpace);
        }
    }
    Ok(())
}

/// Appends the non-empty extents of `part` to `flat_extents`, coalescing adjacent linear extents
/// and normalizing `ZERO` extents, and appends its linear extents (validated to lie within their
/// block devices) to `linear_intervals`. Returns the partition's bytes backed by linear extents.
fn flatten_partition_extents(
    builder: &MetadataBuilder,
    part: &PartitionEntry,
    flat_extents: &mut Vec<LpMetadataExtent>,
    linear_intervals: &mut Vec<DeviceSectorRange>,
) -> Result<u64, LiblpError> {
    push_linear_extent_intervals(linear_intervals, &part.extents, &builder.block_devices)?;
    let first_idx = flat_extents.len();
    let mut bytes_on_disk: u64 = 0;
    for ext in &part.extents {
        if ext.num_sectors == 0 {
            continue;
        }
        match ext.target_type {
            LP_TARGET_TYPE_LINEAR => {
                let ext_bytes = ext
                    .num_sectors
                    .checked_mul(SECTOR_BYTES)
                    .ok_or(LiblpError::ArithmeticOverflow)?;
                bytes_on_disk =
                    bytes_on_disk.checked_add(ext_bytes).ok_or(LiblpError::ArithmeticOverflow)?;
                coalesce_or_push_linear_extent(flat_extents, first_idx, ext)?;
            }
            LP_TARGET_TYPE_ZERO => {
                flat_extents.try_reserve(1).map_err(|_| LiblpError::OutOfMemory)?;
                flat_extents.push(LpMetadataExtent {
                    num_sectors: ext.num_sectors,
                    target_type: LP_TARGET_TYPE_ZERO,
                    target_data: 0,
                    target_source: 0,
                });
            }
            _ => return Err(LiblpError::InvalidTable),
        }
    }
    Ok(bytes_on_disk)
}

/// Flattens partitions and extents, coalescing adjacent linear extents and normalizing `ZERO`
/// extents, validates attributes/bounds/group limits, and re-checks pairwise disjointness across
/// all linear extents.
fn flatten_partitions(
    builder: &MetadataBuilder,
) -> Result<(Vec<LpMetadataPartition>, Vec<LpMetadataExtent>), LiblpError> {
    let mut flat_parts: Vec<LpMetadataPartition> = Vec::new();
    flat_parts.try_reserve_exact(builder.partitions.len()).map_err(|_| LiblpError::OutOfMemory)?;
    let mut flat_extents: Vec<LpMetadataExtent> = Vec::new();
    let mut linear_intervals: Vec<DeviceSectorRange> = Vec::new();
    let mut group_used: Vec<u64> = Vec::new();
    group_used.try_reserve_exact(builder.groups.len()).map_err(|_| LiblpError::OutOfMemory)?;
    group_used.resize(builder.groups.len(), 0);

    for part in &builder.partitions {
        if (part.attributes & !LP_PARTITION_ATTRIBUTE_MASK) != 0 {
            return Err(LiblpError::InvalidTable);
        }
        let g_idx = usize::try_from(part.group_index).map_err(|_| LiblpError::InvalidTable)?;
        if g_idx >= builder.groups.len() {
            return Err(LiblpError::InvalidTable);
        }
        let first_idx = flat_extents.len();
        let part_bytes_on_disk =
            flatten_partition_extents(builder, part, &mut flat_extents, &mut linear_intervals)?;
        group_used[g_idx] = group_used[g_idx]
            .checked_add(part_bytes_on_disk)
            .ok_or(LiblpError::ArithmeticOverflow)?;

        flat_parts.push(LpMetadataPartition {
            name: part.name,
            attributes: part.attributes,
            first_extent_index: u32::try_from(first_idx)
                .map_err(|_| LiblpError::InsufficientSpace)?,
            num_extents: u32::try_from(flat_extents.len() - first_idx)
                .map_err(|_| LiblpError::InsufficientSpace)?,
            group_index: part.group_index,
        });
    }

    // Re-verify pairwise disjointness across all serialized linear extents as a write-time gate.
    validate_disjoint_device_intervals(&mut linear_intervals)?;
    validate_group_quotas(&builder.groups, &group_used)?;
    Ok((flat_parts, flat_extents))
}

/// Writes the 4 metadata tables into `out_slot[header_size..total_size]`, zeroing `group.flags`.
fn write_tables(
    builder: &MetadataBuilder,
    flat_parts: &[LpMetadataPartition],
    flat_extents: &[LpMetadataExtent],
    out_slot: &mut [u8],
) -> Result<WrittenTables, LiblpError> {
    let max_size = usize::try_from(builder.geometry.metadata_max_size)
        .map_err(|_| LiblpError::InvalidHeader)?;
    let out_slot = out_slot.get_mut(..max_size).ok_or(LiblpError::BufferTooSmall)?;

    let header_size = size_of::<LpMetadataHeader>();
    let parts_len = flat_parts
        .len()
        .checked_mul(size_of::<LpMetadataPartition>())
        .ok_or(LiblpError::ArithmeticOverflow)?;
    let exts_len = flat_extents
        .len()
        .checked_mul(size_of::<LpMetadataExtent>())
        .ok_or(LiblpError::ArithmeticOverflow)?;
    let groups_len = builder
        .groups
        .len()
        .checked_mul(size_of::<LpMetadataPartitionGroup>())
        .ok_or(LiblpError::ArithmeticOverflow)?;
    let bdevs_len = builder
        .block_devices
        .len()
        .checked_mul(size_of::<LpMetadataBlockDevice>())
        .ok_or(LiblpError::ArithmeticOverflow)?;
    let exts_offset = parts_len;
    let groups_offset = exts_offset.checked_add(exts_len).ok_or(LiblpError::ArithmeticOverflow)?;
    let bdevs_offset =
        groups_offset.checked_add(groups_len).ok_or(LiblpError::ArithmeticOverflow)?;
    let tables_size = bdevs_offset.checked_add(bdevs_len).ok_or(LiblpError::ArithmeticOverflow)?;
    let total_size = header_size.checked_add(tables_size).ok_or(LiblpError::ArithmeticOverflow)?;
    if total_size > max_size {
        return Err(LiblpError::InsufficientSpace);
    }

    // All offsets below are bounded by `total_size`, which was computed with checked arithmetic.
    let tables = &mut out_slot[header_size..total_size];
    tables[..exts_offset].copy_from_slice(flat_parts.as_bytes());
    tables[exts_offset..groups_offset].copy_from_slice(flat_extents.as_bytes());
    for (i, group) in builder.groups.iter().enumerate() {
        let mut g = *group;
        g.flags = 0;
        let off = groups_offset + i * size_of::<LpMetadataPartitionGroup>();
        tables[off..off + size_of::<LpMetadataPartitionGroup>()].copy_from_slice(g.as_bytes());
    }
    tables[bdevs_offset..].copy_from_slice(builder.block_devices.as_slice().as_bytes());

    Ok(WrittenTables { exts_offset, groups_offset, bdevs_offset, tables_size, total_size })
}

/// Computes `tables_checksum` and `header_checksum` and builds the v10.2 [`LpMetadataHeader`].
fn build_header(
    builder: &MetadataBuilder,
    flat_parts: &[LpMetadataPartition],
    flat_extents: &[LpMetadataExtent],
    written: &WrittenTables,
    table_bytes: &[u8],
    hasher: &mut impl HashOps,
) -> Result<LpMetadataHeader, LiblpError> {
    let tables_checksum = sha256_bytes(table_bytes, hasher);
    let mut header = LpMetadataHeader {
        magic: LP_METADATA_HEADER_MAGIC,
        major_version: LP_METADATA_MAJOR_VERSION as u16,
        minor_version: LP_METADATA_MINOR_VERSION_MAX as u16,
        header_size: u32::try_from(size_of::<LpMetadataHeader>())
            .map_err(|_| LiblpError::InvalidHeader)?,
        header_checksum: [0; 32],
        tables_size: u32::try_from(written.tables_size).map_err(|_| LiblpError::InvalidHeader)?,
        tables_checksum,
        partitions: LpMetadataTableDescriptor {
            offset: 0,
            num_entries: u32::try_from(flat_parts.len())
                .map_err(|_| LiblpError::InsufficientSpace)?,
            entry_size: size_of::<LpMetadataPartition>() as u32,
        },
        extents: LpMetadataTableDescriptor {
            offset: u32::try_from(written.exts_offset)
                .map_err(|_| LiblpError::InsufficientSpace)?,
            num_entries: u32::try_from(flat_extents.len())
                .map_err(|_| LiblpError::InsufficientSpace)?,
            entry_size: size_of::<LpMetadataExtent>() as u32,
        },
        groups: LpMetadataTableDescriptor {
            offset: u32::try_from(written.groups_offset)
                .map_err(|_| LiblpError::InsufficientSpace)?,
            num_entries: u32::try_from(builder.groups.len())
                .map_err(|_| LiblpError::InsufficientSpace)?,
            entry_size: size_of::<LpMetadataPartitionGroup>() as u32,
        },
        block_devices: LpMetadataTableDescriptor {
            offset: u32::try_from(written.bdevs_offset)
                .map_err(|_| LiblpError::InsufficientSpace)?,
            num_entries: u32::try_from(builder.block_devices.len())
                .map_err(|_| LiblpError::InsufficientSpace)?,
            entry_size: size_of::<LpMetadataBlockDevice>() as u32,
        },
        flags: builder.header_flags,
        reserved: [0; 124],
    };
    header.header_checksum = sha256_bytes(header.as_bytes(), hasher);
    Ok(header)
}

/// Flattens `builder` into a v10.2 LP metadata slot inside `out_slot`, coalescing adjacent linear
/// extents, validating group limits and extent/slot bounds, zeroing `group.flags` and
/// `header.reserved`, and computing table + header SHA-256 checksums.
///
/// Returns the exact serialized byte length (`header_size + tables_size`, with no 4 KiB padding).
pub(crate) fn serialize_builder(
    builder: &MetadataBuilder,
    hasher: &mut impl HashOps,
    out_slot: &mut [u8],
) -> Result<usize, LiblpError> {
    validate_layout(builder)?;
    let (flat_parts, flat_extents) = flatten_partitions(builder)?;
    let written = write_tables(builder, &flat_parts, &flat_extents, out_slot)?;
    let header_size = size_of::<LpMetadataHeader>();
    let header = build_header(
        builder,
        &flat_parts,
        &flat_extents,
        &written,
        &out_slot[header_size..written.total_size],
        hasher,
    )?;
    out_slot[..header_size].copy_from_slice(header.as_bytes());
    Ok(written.total_size)
}
