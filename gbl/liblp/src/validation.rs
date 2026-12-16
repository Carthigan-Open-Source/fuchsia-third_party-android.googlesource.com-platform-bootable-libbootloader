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

//! Shared validation helpers for `parser`, `builder`, and `serializer`.

use alloc::vec::Vec;
use core::mem::size_of;
use zerocopy::ByteSlice;

use crate::{
    get_total_metadata_size, parser::LpMetadata, LiblpError, LpMetadataBlockDevice,
    LpMetadataExtent, LpMetadataGeometry, LpMetadataHeader, LpMetadataPartition,
    LP_BLOCK_DEVICE_SLOT_SUFFIXED, LP_SECTOR_SIZE, LP_TARGET_TYPE_LINEAR, LP_TARGET_TYPE_ZERO,
    SECTOR_BYTES,
};

/// Half-open sector interval `[start, end)` on a single backing block device.
#[derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct SectorRange {
    pub(crate) start: u64,
    pub(crate) end: u64,
}

/// Half-open sector interval `[start, end)` tagged with its backing block device index.
#[derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct DeviceSectorRange {
    pub(crate) dev_idx: u32,
    pub(crate) start: u64,
    pub(crate) end: u64,
}

/// Half-open index interval `[start, end)` into a metadata extent table.
#[derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct IndexRange {
    start: u64,
    end: u64,
}

/// Validates geometry fields matching Android `liblp` `ParseGeometry`: `metadata_slot_count`
/// must be non-zero, `metadata_max_size` must be a multiple of `LP_SECTOR_SIZE`, and the total
/// metadata region must not overflow 64 bits. `logical_block_size` is intentionally not checked
/// at parse time.
pub(crate) fn validate_geometry_limits(geometry: &LpMetadataGeometry) -> Result<(), LiblpError> {
    if geometry.metadata_slot_count == 0
        || (geometry.metadata_max_size as usize) < size_of::<LpMetadataHeader>()
        || !geometry.metadata_max_size.is_multiple_of(LP_SECTOR_SIZE)
    {
        return Err(LiblpError::InvalidHeader);
    }
    let _ = get_total_metadata_size(geometry.metadata_max_size, geometry.metadata_slot_count)?;
    Ok(())
}

/// Verifies that the primary + backup metadata region fits before `super_bdev.first_logical_sector`.
pub(crate) fn validate_metadata_region_fit(
    geometry: &LpMetadataGeometry,
    super_bdev: &LpMetadataBlockDevice,
) -> Result<(), LiblpError> {
    let total_meta_bytes =
        get_total_metadata_size(geometry.metadata_max_size, geometry.metadata_slot_count)?;
    let first_logical_byte = super_bdev
        .first_logical_sector
        .checked_mul(SECTOR_BYTES)
        .ok_or(LiblpError::InvalidTable)?;
    if total_meta_bytes > first_logical_byte {
        return Err(LiblpError::InvalidTable);
    }
    Ok(())
}

/// Rejects retrofit slot-suffixed block devices (`LP_BLOCK_DEVICE_SLOT_SUFFIXED`).
pub(crate) fn validate_no_slot_suffixed_block_devices(
    block_devices: &[LpMetadataBlockDevice],
) -> Result<(), LiblpError> {
    for bdev in block_devices {
        if (bdev.flags & LP_BLOCK_DEVICE_SLOT_SUFFIXED) != 0 {
            return Err(LiblpError::InvalidTable);
        }
    }
    Ok(())
}

/// Matches Android `liblp` `ValidateAndSerializeMetadata`: every block device must fit at least
/// one sector at `first_logical_sector`.
pub(crate) fn validate_block_device_sizes(
    block_devices: &[LpMetadataBlockDevice],
) -> Result<(), LiblpError> {
    for bdev in block_devices {
        let min_bytes = bdev
            .first_logical_sector
            .checked_add(1)
            .and_then(|s| s.checked_mul(SECTOR_BYTES))
            .ok_or(LiblpError::ArithmeticOverflow)?;
        if min_bytes > bdev.size {
            return Err(LiblpError::InvalidTable);
        }
    }
    Ok(())
}

/// Validates that a non-empty `LP_TARGET_TYPE_LINEAR` extent lies within its backing block device
/// `[first_logical_sector, bdev.size / SECTOR_BYTES]`, returning its half-open
/// [`DeviceSectorRange`].
pub(crate) fn validate_linear_extent_bounds(
    ext: &LpMetadataExtent,
    block_devices: &[LpMetadataBlockDevice],
) -> Result<DeviceSectorRange, LiblpError> {
    let dev_idx = usize::try_from(ext.target_source).map_err(|_| LiblpError::InvalidTable)?;
    let bdev = block_devices.get(dev_idx).ok_or(LiblpError::InvalidTable)?;
    let bdev_sectors = bdev.size / SECTOR_BYTES;
    let start = ext.target_data;
    let end = start.checked_add(ext.num_sectors).ok_or(LiblpError::ArithmeticOverflow)?;
    if start < bdev.first_logical_sector || end > bdev_sectors {
        return Err(LiblpError::InvalidTable);
    }
    Ok(DeviceSectorRange { dev_idx: ext.target_source, start, end })
}

/// Appends the [`DeviceSectorRange`] of every non-empty `LP_TARGET_TYPE_LINEAR` extent in `exts`
/// to `intervals`, validating each lies within its backing block device.
pub(crate) fn push_linear_extent_intervals(
    intervals: &mut Vec<DeviceSectorRange>,
    exts: &[LpMetadataExtent],
    block_devices: &[LpMetadataBlockDevice],
) -> Result<(), LiblpError> {
    for ext in exts {
        if ext.target_type != LP_TARGET_TYPE_LINEAR || ext.num_sectors == 0 {
            continue;
        }
        let range = validate_linear_extent_bounds(ext, block_devices)?;
        intervals.try_reserve(1).map_err(|_| LiblpError::OutOfMemory)?;
        intervals.push(range);
    }
    Ok(())
}

/// Validates that per-device [`DeviceSectorRange`] intervals are pairwise disjoint.
pub(crate) fn validate_disjoint_device_intervals(
    intervals: &mut [DeviceSectorRange],
) -> Result<(), LiblpError> {
    intervals.sort_unstable();
    for pair in intervals.windows(2) {
        if pair[0].dev_idx == pair[1].dev_idx && pair[1].start < pair[0].end {
            return Err(LiblpError::InvalidTable);
        }
    }
    Ok(())
}

/// Validates that partitions reference disjoint index ranges in `metadata.extents` (preventing
/// N×M amplification).
fn validate_disjoint_index_ranges(partitions: &[LpMetadataPartition]) -> Result<(), LiblpError> {
    let mut index_ranges: Vec<IndexRange> = Vec::new();
    index_ranges.try_reserve_exact(partitions.len()).map_err(|_| LiblpError::OutOfMemory)?;
    for part in partitions {
        if part.num_extents == 0 {
            continue;
        }
        let start = u64::from(part.first_extent_index);
        let end = start.checked_add(u64::from(part.num_extents)).ok_or(LiblpError::InvalidTable)?;
        index_ranges.push(IndexRange { start, end });
    }
    index_ranges.sort_unstable();
    for pair in index_ranges.windows(2) {
        if pair[1].start < pair[0].end {
            return Err(LiblpError::InvalidTable);
        }
    }
    Ok(())
}

/// Validates that partitions reference disjoint index ranges in `metadata.extents` (preventing
/// N×M amplification) and that all `LP_TARGET_TYPE_LINEAR` extents referenced by partitions lie
/// within their backing block device bounds and do not overlap one another.
pub(crate) fn validate_disjoint_linear_extents<B: ByteSlice>(
    metadata: &LpMetadata<B>,
) -> Result<(), LiblpError> {
    validate_disjoint_index_ranges(&metadata.partitions)?;
    let mut intervals: Vec<DeviceSectorRange> = Vec::new();
    for part in metadata.partitions.iter() {
        push_linear_extent_intervals(
            &mut intervals,
            metadata.partition_extents(part)?,
            &metadata.block_devices,
        )?;
    }
    validate_disjoint_device_intervals(&mut intervals)
}

/// Validates that every item's name is non-empty valid UTF-8 and that no two items share a name.
pub(crate) fn validate_unique_names<'a, T>(
    items: &'a [T],
    get_name: impl Fn(&'a T) -> Result<&'a str, LiblpError>,
) -> Result<(), LiblpError> {
    let mut names: Vec<&'a str> = Vec::new();
    names.try_reserve_exact(items.len()).map_err(|_| LiblpError::OutOfMemory)?;
    for item in items {
        names.push(get_name(item)?);
    }
    names.sort_unstable();
    for pair in names.windows(2) {
        if pair[0] == pair[1] {
            return Err(LiblpError::InvalidTable);
        }
    }
    Ok(())
}

/// Filters `raw_exts` into an owned `Vec<LpMetadataExtent>`, dropping zero-sector extents and
/// rejecting unknown `target_type` values with `unknown_type_err`.
pub(crate) fn collect_valid_extents(
    raw_exts: &[LpMetadataExtent],
    unknown_type_err: LiblpError,
) -> Result<Vec<LpMetadataExtent>, LiblpError> {
    let mut exts = Vec::new();
    exts.try_reserve_exact(raw_exts.len()).map_err(|_| LiblpError::OutOfMemory)?;
    for &ext in raw_exts {
        if ext.num_sectors == 0 {
            continue;
        }
        match ext.target_type {
            LP_TARGET_TYPE_LINEAR | LP_TARGET_TYPE_ZERO => exts.push(ext),
            _ => return Err(unknown_type_err),
        }
    }
    Ok(exts)
}
