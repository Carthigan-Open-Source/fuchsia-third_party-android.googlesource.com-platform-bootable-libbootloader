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

//! `update-super` partition import for [`MetadataBuilder`], mirroring Android `liblp`'s
//! `MetadataBuilder::ImportPartitions`.

use alloc::vec::Vec;
use zerocopy::ByteSlice;

use super::{MetadataBuilder, PartitionEntry};
use crate::{
    block_device_partition_name, group_name,
    parser::LpMetadata,
    partition_name, partition_slot_suffix,
    validation::{
        collect_valid_extents, push_linear_extent_intervals, validate_disjoint_device_intervals,
        validate_disjoint_linear_extents, validate_unique_names,
    },
    AbSlot, LiblpError, LpMetadataExtent, LpMetadataPartition, COW_GROUP_NAME,
    LP_HEADER_FLAG_VIRTUAL_AB_DEVICE,
};

/// Maps every error except `LiblpError::OutOfMemory` to `LiblpError::IncompatibleLayout`.
fn map_non_oom(e: LiblpError) -> LiblpError {
    match e {
        LiblpError::OutOfMemory => LiblpError::OutOfMemory,
        _ => LiblpError::IncompatibleLayout,
    }
}

impl MetadataBuilder {
    /// Returns `true` if `old_part` should be preserved across `update-super`, mirroring
    /// fastbootd's `UpdateSuper`: drops partitions with the current slot's suffix (`current_slot`;
    /// `None` on non-A/B devices), partitions with the other slot's suffix when `virtual_ab`,
    /// `"cow"` group partitions, and `"scratch"`. fastbootd reads `virtual_ab` from
    /// `ro.virtual_ab.enabled`; [`Self::import_partitions`] takes it from the LP header flags.
    fn should_preserve_partition<B: ByteSlice>(
        old_meta: &LpMetadata<B>,
        old_part: &LpMetadataPartition,
        current_slot: Option<AbSlot>,
        virtual_ab: bool,
    ) -> Result<bool, LiblpError> {
        let name = partition_name(old_part).map_err(|_| LiblpError::IncompatibleLayout)?;
        if let Some(slot) = current_slot {
            let part_suffix = partition_slot_suffix(name);
            if part_suffix == slot.suffix() || (part_suffix == slot.other().suffix() && virtual_ab)
            {
                return Ok(false);
            }
        }
        let group =
            old_meta.partition_group(old_part).map_err(|_| LiblpError::IncompatibleLayout)?;
        if group_name(group).map_err(|_| LiblpError::IncompatibleLayout)? == COW_GROUP_NAME {
            return Ok(false);
        }
        Ok(name != "scratch")
    }

    /// Validates that `old_meta` and `self` have identical block device count, names, sizes, and
    /// `first_logical_sector` offsets.
    fn validate_compatible_block_devices<B: ByteSlice>(
        &self,
        old_meta: &LpMetadata<B>,
    ) -> Result<(), LiblpError> {
        if old_meta.block_devices.len() != self.block_devices.len() {
            return Err(LiblpError::IncompatibleLayout);
        }
        for (old_bd, new_bd) in old_meta.block_devices.iter().zip(self.block_devices.iter()) {
            let old_name =
                block_device_partition_name(old_bd).map_err(|_| LiblpError::IncompatibleLayout)?;
            let new_name =
                block_device_partition_name(new_bd).map_err(|_| LiblpError::IncompatibleLayout)?;
            if old_bd.first_logical_sector != new_bd.first_logical_sector
                || old_bd.size != new_bd.size
                || old_name != new_name
            {
                return Err(LiblpError::IncompatibleLayout);
            }
        }
        Ok(())
    }

    /// Inserts or updates a preserved partition entry in `self`, returning its group index. Like
    /// Android `ImportPartition`, a partition that already exists (empty) in `self` keeps its own
    /// attributes and group.
    fn insert_or_update_preserved_partition<B: ByteSlice>(
        &mut self,
        old_meta: &LpMetadata<B>,
        old_part: &LpMetadataPartition,
        name: &str,
        old_exts: Vec<LpMetadataExtent>,
    ) -> Result<u32, LiblpError> {
        if let Some(idx) = self.find_partition_index(name) {
            if self.partitions[idx].size_bytes()? > 0 {
                return Err(LiblpError::IncompatibleLayout);
            }
            self.partitions[idx].extents = old_exts;
            return Ok(self.partitions[idx].group_index);
        }

        let old_group =
            old_meta.partition_group(old_part).map_err(|_| LiblpError::IncompatibleLayout)?;
        let old_gname = group_name(old_group).map_err(|_| LiblpError::IncompatibleLayout)?;
        let new_group_idx = self
            .groups
            .iter()
            .position(|g| group_name(g).ok() == Some(old_gname))
            .ok_or(LiblpError::IncompatibleLayout)?;
        let group_index =
            u32::try_from(new_group_idx).map_err(|_| LiblpError::IncompatibleLayout)?;
        self.partitions.try_reserve(1).map_err(|_| LiblpError::OutOfMemory)?;
        self.partitions.push(PartitionEntry {
            name: old_part.name,
            attributes: old_part.attributes,
            group_index,
            extents: old_exts,
        });
        Ok(group_index)
    }

    /// Imports a single preserved partition `old_part` from `old_meta` into `self` and enforces
    /// its target group's `maximum_size`.
    fn import_single_partition<B: ByteSlice>(
        &mut self,
        old_meta: &LpMetadata<B>,
        old_part: &LpMetadataPartition,
    ) -> Result<(), LiblpError> {
        let name = partition_name(old_part).map_err(|_| LiblpError::IncompatibleLayout)?;
        let raw_exts =
            old_meta.partition_extents(old_part).map_err(|_| LiblpError::IncompatibleLayout)?;
        let old_exts = collect_valid_extents(raw_exts, LiblpError::IncompatibleLayout)?;
        let group_index =
            self.insert_or_update_preserved_partition(old_meta, old_part, name, old_exts)?;

        let group_max = self
            .groups
            .get(usize::try_from(group_index).map_err(|_| LiblpError::IncompatibleLayout)?)
            .ok_or(LiblpError::IncompatibleLayout)?
            .maximum_size;
        if group_max > 0 && self.group_bytes_on_disk(group_index)? > group_max {
            return Err(LiblpError::IncompatibleLayout);
        }
        Ok(())
    }

    /// Validates that all linear extents across all partitions in `self` lie within their block
    /// devices and are pairwise disjoint.
    fn validate_extents_disjoint(&self) -> Result<(), LiblpError> {
        let mut intervals = Vec::new();
        for p in &self.partitions {
            push_linear_extent_intervals(&mut intervals, &p.extents, &self.block_devices)
                .map_err(map_non_oom)?;
        }
        validate_disjoint_device_intervals(&mut intervals)
            .map_err(|_| LiblpError::IncompatibleLayout)
    }

    /// Returns `true` if [`Self::import_partitions`] keeps `old_part` of `old_meta`, so that
    /// callers can check the partitions an `update-super` drops or replaces before writing.
    pub fn import_preserves_partition<B: ByteSlice>(
        &self,
        old_meta: &LpMetadata<B>,
        old_part: &LpMetadataPartition,
        current_slot: Option<AbSlot>,
    ) -> Result<bool, LiblpError> {
        let virtual_ab =
            ((old_meta.metadata.flags | self.header_flags) & LP_HEADER_FLAG_VIRTUAL_AB_DEVICE) != 0;
        Self::should_preserve_partition(old_meta, old_part, current_slot, virtual_ab)
    }

    /// Imports the partitions of `old_meta` that fastbootd's `UpdateSuper` preserves (see
    /// `should_preserve_partition`) into `self`, mirroring Android
    /// `MetadataBuilder::ImportPartitions`. `current_slot` is the current A/B slot, or `None` on
    /// non-A/B devices. The device is treated as Virtual A/B if the old or new metadata has
    /// `LP_HEADER_FLAG_VIRTUAL_AB_DEVICE` set.
    pub fn import_partitions<B: ByteSlice>(
        &mut self,
        old_meta: &LpMetadata<B>,
        current_slot: Option<AbSlot>,
    ) -> Result<(), LiblpError> {
        validate_unique_names(&old_meta.partitions, partition_name).map_err(map_non_oom)?;
        let mut preserved = Vec::new();
        for part in old_meta.partitions.iter() {
            if self.import_preserves_partition(old_meta, part, current_slot)? {
                preserved.try_reserve(1).map_err(|_| LiblpError::OutOfMemory)?;
                preserved.push(part);
            }
        }
        if preserved.is_empty() {
            return Ok(());
        }
        validate_disjoint_linear_extents(old_meta).map_err(map_non_oom)?;
        self.validate_compatible_block_devices(old_meta)?;

        // Stage into a fallibly cloned builder so errors leave `self` untouched.
        let mut staged = self.try_clone()?;
        for old_part in preserved {
            staged.import_single_partition(old_meta, old_part)?;
        }
        staged.validate_extents_disjoint()?;
        *self = staged;
        Ok(())
    }
}
