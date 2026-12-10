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

//! Partition resizing and free-space allocation for [`MetadataBuilder`].

use alloc::vec::Vec;
use core::cmp::min;

use super::MetadataBuilder;
use crate::{
    block_device_partition_name, partition_slot_suffix,
    validation::{DeviceSectorRange, SectorRange},
    LiblpError, LpMetadataBlockDevice, LpMetadataExtent, LP_HEADER_FLAG_VIRTUAL_AB_DEVICE,
    LP_PARTITION_ATTR_UPDATED, LP_SECTOR_SIZE, LP_TARGET_TYPE_LINEAR, SECTOR_BYTES,
    SUPER_PARTITION_NAME,
};

/// Result of extending a partition's final linear extent in place.
struct TailExtension {
    /// Sectors added to the final extent.
    sectors: u64,
    /// The tail device index and its sorted occupied intervals, with the final extent's interval
    /// already grown by `sectors`.
    occupied: Option<(u32, Vec<SectorRange>)>,
}

impl MetadataBuilder {
    fn validated_sectors_per_block(&self) -> Result<u64, LiblpError> {
        let lbs = self.geometry.logical_block_size;
        if lbs == 0 || !lbs.is_multiple_of(LP_SECTOR_SIZE) {
            return Err(LiblpError::InvalidHeader);
        }
        Ok(u64::from(lbs) / SECTOR_BYTES)
    }

    fn check_group_quota(&self, group_index: u32, extra_bytes: u64) -> Result<(), LiblpError> {
        let group_max = self
            .groups
            .get(usize::try_from(group_index).map_err(|_| LiblpError::InvalidTable)?)
            .ok_or(LiblpError::InvalidTable)?
            .maximum_size;
        if group_max > 0 {
            let group_used = self.group_bytes_on_disk(group_index)?;
            // Match Android ValidatePartitionSizeChange: rejects when group is already >= max.
            if group_used >= group_max || extra_bytes > group_max - group_used {
                return Err(LiblpError::InsufficientSpace);
            }
        }
        Ok(())
    }

    /// Collects sorted occupied half-open [`SectorRange`] intervals on `dev_idx`.
    fn occupied_intervals(&self, dev_idx: u32) -> Result<Vec<SectorRange>, LiblpError> {
        let mut intervals = Vec::new();
        for p in &self.partitions {
            for ext in &p.extents {
                if ext.target_type == LP_TARGET_TYPE_LINEAR
                    && ext.target_source == dev_idx
                    && ext.num_sectors > 0
                {
                    let end = ext
                        .target_data
                        .checked_add(ext.num_sectors)
                        .ok_or(LiblpError::ArithmeticOverflow)?;
                    intervals.try_reserve(1).map_err(|_| LiblpError::OutOfMemory)?;
                    intervals.push(SectorRange { start: ext.target_data, end });
                }
            }
        }
        intervals.sort_unstable();
        Ok(intervals)
    }

    /// Collects aligned free [`DeviceSectorRange`] gaps across all block devices (bounded by
    /// `[first_logical_sector, bdev.size / SECTOR_BYTES)`), reusing `cached_occupied` for its
    /// device so no device is scanned twice. Regions are not yet rounded to whole logical blocks
    /// so [`Self::prioritize_second_half_of_super`] can split at the midpoint first.
    fn free_regions(
        &self,
        cached_occupied: Option<(u32, &[SectorRange])>,
    ) -> Result<Vec<DeviceSectorRange>, LiblpError> {
        let mut free = Vec::new();
        for (idx, bdev) in self.block_devices.iter().enumerate() {
            let dev_idx = u32::try_from(idx).map_err(|_| LiblpError::InvalidTable)?;
            let last_sector = bdev.size / SECTOR_BYTES;
            let owned_occupied;
            let occupied: &[SectorRange] = match cached_occupied {
                Some((cached_dev, occ)) if cached_dev == dev_idx => occ,
                _ => {
                    owned_occupied = self.occupied_intervals(dev_idx)?;
                    owned_occupied.as_slice()
                }
            };
            let mut cursor = bdev.first_logical_sector;
            let mut push_gap = |gap_start: u64, gap_end: u64| -> Result<(), LiblpError> {
                if let Ok(aligned) = align_sector_up(bdev, gap_start) {
                    if aligned < gap_end {
                        free.try_reserve(1).map_err(|_| LiblpError::OutOfMemory)?;
                        free.push(DeviceSectorRange { dev_idx, start: aligned, end: gap_end });
                    }
                }
                Ok(())
            };
            for occ in occupied {
                if occ.start > cursor {
                    push_gap(cursor, min(occ.start, last_sector))?;
                }
                if occ.end > cursor {
                    cursor = occ.end;
                }
            }
            if cursor < last_sector {
                push_gap(cursor, last_sector)?;
            }
        }
        Ok(free)
    }

    /// Returns whether growing `name` should prefer the second half of `super`, mirroring Android
    /// `liblp`'s `IsABDevice() && ShouldHalveSuper() && GetPartitionSlotSuffix(name) == "_b"`.
    /// Virtual A/B is detected from `LP_HEADER_FLAG_VIRTUAL_AB_DEVICE`.
    fn should_prioritize_second_half_of_super(&self, name: &str) -> bool {
        self.is_ab_device
            && (self.header_flags & LP_HEADER_FLAG_VIRTUAL_AB_DEVICE) == 0
            && self.block_devices.first().and_then(|b| block_device_partition_name(b).ok())
                == Some(SUPER_PARTITION_NAME)
            && partition_slot_suffix(name) == "_b"
    }

    /// Mirrors Android `liblp`'s `MetadataBuilder::PrioritizeSecondHalfOfSuper`: moves the free
    /// regions of `block_devices[0]` above its aligned midpoint (splitting the region that spans
    /// it) ahead of all other regions.
    fn prioritize_second_half_of_super(
        &self,
        free: Vec<DeviceSectorRange>,
    ) -> Result<Vec<DeviceSectorRange>, LiblpError> {
        let Some(super_bdev) = self.block_devices.first() else {
            return Ok(free);
        };
        let first_sector = super_bdev.first_logical_sector;
        let Some(span) = (super_bdev.size / SECTOR_BYTES).checked_sub(first_sector) else {
            return Ok(free);
        };
        let Ok(midpoint) = align_sector_up(super_bdev, first_sector + span / 2) else {
            return Ok(free);
        };
        let mut first_half = Vec::new();
        let mut second_half = Vec::new();
        first_half.try_reserve(free.len()).map_err(|_| LiblpError::OutOfMemory)?;
        second_half.try_reserve(free.len() + 1).map_err(|_| LiblpError::OutOfMemory)?;
        for region in free {
            if region.dev_idx != 0 || region.end <= midpoint {
                first_half.push(region);
            } else if region.start < midpoint {
                first_half.push(DeviceSectorRange { end: midpoint, ..region });
                second_half.push(DeviceSectorRange { start: midpoint, ..region });
            } else {
                second_half.push(region);
            }
        }
        second_half.try_reserve(first_half.len()).map_err(|_| LiblpError::OutOfMemory)?;
        second_half.extend(first_half);
        Ok(second_half)
    }

    /// Computes how far the final linear extent of `self.partitions[part_idx]` can grow in place
    /// (up to `sectors_needed`), without modifying `self.partitions`.
    fn plan_tail_extension(
        &self,
        part_idx: usize,
        sectors_needed: u64,
        sectors_per_block: u64,
    ) -> Result<TailExtension, LiblpError> {
        let none = TailExtension { sectors: 0, occupied: None };
        let Some(&last) = self.partitions[part_idx].extents.last() else {
            return Ok(none);
        };
        if last.target_type != LP_TARGET_TYPE_LINEAR || last.num_sectors == 0 {
            return Ok(none);
        }
        let tail_dev = last.target_source;
        let bdev = self
            .block_devices
            .get(usize::try_from(tail_dev).map_err(|_| LiblpError::InvalidTable)?)
            .ok_or(LiblpError::InvalidTable)?;
        let mut occupied = self.occupied_intervals(tail_dev)?;
        let sectors =
            extendable_tail_sectors(&last, bdev, &occupied, sectors_needed, sectors_per_block)?;
        // Record the grown final extent so free-space allocation cannot reuse its new tail.
        let extent_end =
            last.target_data.checked_add(last.num_sectors).ok_or(LiblpError::ArithmeticOverflow)?;
        if let Some(occ) =
            occupied.iter_mut().find(|occ| occ.start == last.target_data && occ.end == extent_end)
        {
            occ.end = extent_end.checked_add(sectors).ok_or(LiblpError::ArithmeticOverflow)?;
        }
        Ok(TailExtension { sectors, occupied: Some((tail_dev, occupied)) })
    }

    /// Allocates `sectors_needed` linear sectors for `self.partitions[part_idx]` from the free
    /// regions of all block devices, returning the new extents without modifying `self`.
    fn allocate_from_free_regions(
        &self,
        part_idx: usize,
        mut sectors_needed: u64,
        sectors_per_block: u64,
        cached_occupied: Option<(u32, &[SectorRange])>,
    ) -> Result<Vec<LpMetadataExtent>, LiblpError> {
        let mut free = self.free_regions(cached_occupied)?;
        if self.should_prioritize_second_half_of_super(self.partitions[part_idx].name_str()?) {
            free = self.prioritize_second_half_of_super(free)?;
        }

        let mut added_extents = Vec::new();
        for region in &free {
            if sectors_needed == 0 {
                break;
            }
            let usable = ((region.end - region.start) / sectors_per_block) * sectors_per_block;
            if usable == 0 {
                continue;
            }
            let take = min(usable, sectors_needed);
            added_extents.try_reserve(1).map_err(|_| LiblpError::OutOfMemory)?;
            added_extents.push(LpMetadataExtent {
                num_sectors: take,
                target_type: LP_TARGET_TYPE_LINEAR,
                target_data: region.start,
                target_source: region.dev_idx,
            });
            sectors_needed -= take;
        }
        if sectors_needed > 0 {
            return Err(LiblpError::InsufficientSpace);
        }
        Ok(added_extents)
    }

    /// Grows `self.partitions[part_idx]` by `sectors_needed` linear sectors, first extending its
    /// final extent in place and then allocating free regions. Allocations are staged locally so
    /// a failing growth leaves `self.partitions` untouched.
    fn grow_partition(
        &mut self,
        part_idx: usize,
        sectors_needed: u64,
        sectors_per_block: u64,
    ) -> Result<(), LiblpError> {
        if sectors_needed == 0 {
            return Ok(());
        }
        let tail = self.plan_tail_extension(part_idx, sectors_needed, sectors_per_block)?;
        let sectors_needed = sectors_needed - tail.sectors;
        let mut added_extents = Vec::new();
        if sectors_needed > 0 {
            let cached_occupied = tail.occupied.as_ref().map(|(dev, occ)| (*dev, occ.as_slice()));
            added_extents = self.allocate_from_free_regions(
                part_idx,
                sectors_needed,
                sectors_per_block,
                cached_occupied,
            )?;
        }

        // Reserve before mutating `last_mut.num_sectors` so commit cannot fail partway on OOM.
        let extents = &mut self.partitions[part_idx].extents;
        extents.try_reserve(added_extents.len()).map_err(|_| LiblpError::OutOfMemory)?;
        if tail.sectors > 0 {
            if let Some(last_mut) = extents.last_mut() {
                last_mut.num_sectors = last_mut
                    .num_sectors
                    .checked_add(tail.sectors)
                    .ok_or(LiblpError::ArithmeticOverflow)?;
            }
        }
        extents.extend(added_extents);
        Ok(())
    }

    /// Resizes `name` to `new_size` (rounded up to `geometry.logical_block_size`), clearing
    /// `LP_PARTITION_ATTR_UPDATED` like fastbootd's `ResizePartitionHandler`, and otherwise
    /// mirroring Android `MetadataBuilder::ResizePartition`.
    pub fn resize_partition(&mut self, name: &str, new_size: u64) -> Result<(), LiblpError> {
        let sectors_per_block = self.validated_sectors_per_block()?;
        let part_idx = self.find_partition_index(name).ok_or(LiblpError::NotFound)?;
        let aligned_size = align_up(new_size, self.geometry.logical_block_size)?;
        let old_size = self.partitions[part_idx].size_bytes()?;

        if aligned_size > old_size {
            let extra_bytes = aligned_size - old_size;
            let extra_sectors = extra_bytes / SECTOR_BYTES;
            if !extra_sectors.is_multiple_of(sectors_per_block) {
                return Err(LiblpError::InvalidTable);
            }
            self.check_group_quota(self.partitions[part_idx].group_index, extra_bytes)?;
            self.grow_partition(part_idx, extra_sectors, sectors_per_block)?;
        } else if aligned_size < old_size {
            self.partitions[part_idx].truncate_sectors(aligned_size / SECTOR_BYTES);
        }

        self.partitions[part_idx].attributes &= !LP_PARTITION_ATTR_UPDATED;
        Ok(())
    }
}

/// Mirrors Android `MetadataBuilder::ExtendFinalExtent`, clamped to `bdev.size / SECTOR_BYTES`
/// and the next occupied interval and rounded down to whole logical blocks.
fn extendable_tail_sectors(
    last: &LpMetadataExtent,
    bdev: &LpMetadataBlockDevice,
    occupied: &[SectorRange],
    sectors_needed: u64,
    sectors_per_block: u64,
) -> Result<u64, LiblpError> {
    let bdev_sectors = bdev.size / SECTOR_BYTES;
    let extent_end =
        last.target_data.checked_add(last.num_sectors).ok_or(LiblpError::ArithmeticOverflow)?;
    let next_aligned = align_sector_up(bdev, extent_end).unwrap_or(bdev_sectors);
    let mut upper_bound = min(next_aligned, bdev_sectors);
    if upper_bound <= extent_end {
        return Ok(0);
    }
    if let Some(occ) = occupied.iter().find(|occ| occ.end > extent_end) {
        upper_bound = min(upper_bound, occ.start);
    }
    if upper_bound <= extent_end {
        return Ok(0);
    }
    let avail = min(upper_bound - extent_end, sectors_needed);
    Ok((avail / sectors_per_block) * sectors_per_block)
}

fn align_up(base: u64, alignment: u32) -> Result<u64, LiblpError> {
    let align = u64::from(alignment);
    if align == 0 {
        return Ok(base);
    }
    base.checked_next_multiple_of(align).ok_or(LiblpError::ArithmeticOverflow)
}

fn align_sector_up(bdev: &LpMetadataBlockDevice, sector: u64) -> Result<u64, LiblpError> {
    let lba_bytes = sector.checked_mul(SECTOR_BYTES).ok_or(LiblpError::ArithmeticOverflow)?;
    let aligned_bytes = align_up(lba_bytes, bdev.alignment)?;
    let sector_aligned_bytes = align_up(aligned_bytes, LP_SECTOR_SIZE)?;
    Ok(sector_aligned_bytes / SECTOR_BYTES)
}
