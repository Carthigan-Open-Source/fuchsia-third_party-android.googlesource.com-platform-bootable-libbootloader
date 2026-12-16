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

//! Owned mutable metadata model (`MetadataBuilder`), mirroring Android `liblp`'s `builder.cpp`.

use alloc::vec::Vec;
use core::ffi::c_char;
use zerocopy::{ByteSlice, IntoBytes};

use crate::{
    block_device_partition_name, group_name, is_valid_partition_name, parse_name,
    parser::LpMetadata,
    partition_name,
    serializer::serialize_builder,
    validation::{
        collect_valid_extents, validate_block_device_sizes, validate_disjoint_linear_extents,
        validate_no_slot_suffixed_block_devices, validate_unique_names,
    },
    HashOps, LiblpError, LpMetadataBlockDevice, LpMetadataExtent, LpMetadataGeometry,
    LpMetadataPartitionGroup, DEFAULT_GROUP_NAME, LP_MAX_NAME_LEN, LP_PARTITION_ATTR_UPDATED,
    LP_TARGET_TYPE_LINEAR, SECTOR_BYTES,
};

mod import;
mod resize;

/// Clones `src` into an owned `Vec<T>`, returning `LiblpError::OutOfMemory` on allocation failure.
fn try_clone_slice<T: Copy>(src: &[T]) -> Result<Vec<T>, LiblpError> {
    let mut out = Vec::new();
    out.try_reserve_exact(src.len()).map_err(|_| LiblpError::OutOfMemory)?;
    out.extend_from_slice(src);
    Ok(out)
}

/// Block device properties reported by the platform, mirroring Android `liblp`'s
/// `BlockDeviceInfo`. Used by [`MetadataBuilder::update_block_device_info`].
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct BlockDeviceInfo {
    /// Size of the block device in bytes.
    pub size: u64,
    /// Preferred allocation alignment in bytes (Linux `BLKIOMIN`). `0` keeps the stored value.
    pub alignment: u32,
    /// Alignment offset in bytes (Linux `BLKALIGNOFF`). `0` keeps the stored value.
    pub alignment_offset: u32,
    /// Logical block size in bytes (Linux `BLKSSZGET`).
    pub logical_block_size: u32,
}

/// Owned mutable entry for one logical partition inside [`MetadataBuilder`].
#[derive(Debug)]
pub(crate) struct PartitionEntry {
    /// NUL-padded UTF-8 partition name (up to `LP_MAX_NAME_LEN` bytes).
    pub(crate) name: [c_char; LP_MAX_NAME_LEN],
    /// Partition attributes bitmask (`LP_PARTITION_ATTR_*`).
    pub(crate) attributes: u32,
    /// Index into `MetadataBuilder::groups`.
    pub(crate) group_index: u32,
    /// Owned list of extents belonging to this partition.
    pub(crate) extents: Vec<LpMetadataExtent>,
}

impl PartitionEntry {
    /// Returns the partition's UTF-8 name.
    pub(crate) fn name_str(&self) -> Result<&str, LiblpError> {
        parse_name(self.name.as_bytes())
    }

    /// Computes total size in bytes across all extents.
    pub(crate) fn size_bytes(&self) -> Result<u64, LiblpError> {
        let mut sectors = 0u64;
        for ext in &self.extents {
            sectors = sectors.checked_add(ext.num_sectors).ok_or(LiblpError::ArithmeticOverflow)?;
        }
        sectors.checked_mul(SECTOR_BYTES).ok_or(LiblpError::ArithmeticOverflow)
    }

    /// Computes bytes backed by `LP_TARGET_TYPE_LINEAR` extents on disk.
    fn bytes_on_disk(&self) -> Result<u64, LiblpError> {
        let mut sectors = 0u64;
        for ext in &self.extents {
            if ext.target_type == LP_TARGET_TYPE_LINEAR {
                sectors =
                    sectors.checked_add(ext.num_sectors).ok_or(LiblpError::ArithmeticOverflow)?;
            }
        }
        sectors.checked_mul(SECTOR_BYTES).ok_or(LiblpError::ArithmeticOverflow)
    }

    /// Truncates this partition's extent list to `target_sectors`.
    fn truncate_sectors(&mut self, target_sectors: u64) {
        let mut kept = 0u64;
        let mut new_len = 0usize;
        for ext in &mut self.extents {
            if kept >= target_sectors {
                break;
            }
            let remain = target_sectors - kept;
            if ext.num_sectors > remain {
                ext.num_sectors = remain;
            }
            kept += ext.num_sectors;
            new_len += 1;
        }
        self.extents.truncate(new_len);
    }
}

/// Owned, mutable copy of a `super` metadata slot that can be serialized back with [`Self::export`].
#[derive(Debug)]
pub struct MetadataBuilder {
    pub(crate) geometry: LpMetadataGeometry,
    pub(crate) header_flags: u32,
    pub(crate) partitions: Vec<PartitionEntry>,
    pub(crate) groups: Vec<LpMetadataPartitionGroup>,
    pub(crate) block_devices: Vec<LpMetadataBlockDevice>,
    /// Whether the device uses A/B slots (Android `MetadataBuilder::IsABDevice()`).
    pub(crate) is_ab_device: bool,
}

impl MetadataBuilder {
    /// Constructs a mutable [`MetadataBuilder`] from a parsed [`LpMetadata`] view.
    ///
    /// Rejects retrofit slot-suffixed block devices, block devices too small to hold a sector at
    /// `first_logical_sector`, overlapping or out-of-bounds linear extents, invalid or duplicate
    /// partition/group/block-device names, and unknown extent target types. Zero-sector extents
    /// are ignored on import.
    pub fn from_metadata<B: ByteSlice>(metadata: &LpMetadata<B>) -> Result<Self, LiblpError> {
        validate_no_slot_suffixed_block_devices(&metadata.block_devices)?;
        validate_block_device_sizes(&metadata.block_devices)?;
        validate_unique_names(&metadata.block_devices, block_device_partition_name)?;
        validate_unique_names(&metadata.groups, group_name)?;
        validate_unique_names(&metadata.partitions, partition_name)?;
        validate_disjoint_linear_extents(metadata)?;

        let mut partitions = Vec::new();
        partitions
            .try_reserve_exact(metadata.partitions.len())
            .map_err(|_| LiblpError::OutOfMemory)?;
        for part in metadata.partitions.iter() {
            let exts =
                collect_valid_extents(metadata.partition_extents(part)?, LiblpError::InvalidTable)?;
            partitions.push(PartitionEntry {
                name: part.name,
                attributes: part.attributes,
                group_index: part.group_index,
                extents: exts,
            });
        }

        Ok(Self {
            geometry: metadata.geometry,
            header_flags: metadata.metadata.flags,
            partitions,
            groups: try_clone_slice(&metadata.groups)?,
            block_devices: try_clone_slice(&metadata.block_devices)?,
            is_ab_device: false,
        })
    }

    /// Sets whether the device uses A/B slots, which Android `liblp` reads from
    /// `ro.boot.slot_suffix` (`MetadataBuilder::IsABDevice()`). Defaults to `false`.
    pub fn set_is_ab_device(&mut self, is_ab_device: bool) {
        self.is_ab_device = is_ab_device;
    }

    /// Refreshes block device `index` from `info`, mirroring Android `liblp`'s
    /// `MetadataBuilder::UpdateBlockDeviceInfo`: returns `false` without changes if the size
    /// does not match or the logical block size is incompatible, and otherwise replaces
    /// `alignment` and `alignment_offset` with the non-zero values from `info`.
    pub fn update_block_device_info(&mut self, index: usize, info: &BlockDeviceInfo) -> bool {
        let Some(bdev) = self.block_devices.get_mut(index) else {
            return false;
        };
        if info.size != bdev.size {
            return false;
        }
        if info.logical_block_size == 0
            || !self.geometry.logical_block_size.is_multiple_of(info.logical_block_size)
        {
            return false;
        }
        if info.alignment != 0 {
            bdev.alignment = info.alignment;
        }
        if info.alignment_offset != 0 {
            bdev.alignment_offset = info.alignment_offset;
        }
        true
    }

    fn find_partition_index(&self, name: &str) -> Option<usize> {
        self.partitions.iter().position(|p| p.name_str().ok() == Some(name))
    }

    fn group_bytes_on_disk(&self, group_index: u32) -> Result<u64, LiblpError> {
        let mut total = 0u64;
        for p in &self.partitions {
            if p.group_index == group_index {
                total =
                    total.checked_add(p.bytes_on_disk()?).ok_or(LiblpError::ArithmeticOverflow)?;
            }
        }
        Ok(total)
    }

    /// Clears `LP_PARTITION_ATTR_UPDATED` on `name` if set; returns whether it changed.
    pub fn clear_partition_updated_attr(&mut self, name: &str) -> bool {
        if let Some(idx) = self.find_partition_index(name) {
            if (self.partitions[idx].attributes & LP_PARTITION_ATTR_UPDATED) != 0 {
                self.partitions[idx].attributes &= !LP_PARTITION_ATTR_UPDATED;
                return true;
            }
        }
        false
    }

    /// Creates a new empty logical partition in the [`DEFAULT_GROUP_NAME`] group, mirroring
    /// Android `MetadataBuilder::AddPartition`.
    pub fn add_partition(&mut self, name: &str) -> Result<(), LiblpError> {
        if !is_valid_partition_name(name) {
            return Err(LiblpError::InvalidName);
        }
        if self.find_partition_index(name).is_some() {
            return Err(LiblpError::AlreadyExists);
        }
        let default_group_idx = self
            .groups
            .iter()
            .position(|g| group_name(g).ok() == Some(DEFAULT_GROUP_NAME))
            .ok_or(LiblpError::InvalidTable)?;

        let mut name_buf = [0 as c_char; LP_MAX_NAME_LEN];
        name_buf.as_mut_bytes()[..name.len()].copy_from_slice(name.as_bytes());
        self.partitions.try_reserve(1).map_err(|_| LiblpError::OutOfMemory)?;
        self.partitions.push(PartitionEntry {
            name: name_buf,
            attributes: 0,
            group_index: u32::try_from(default_group_idx).map_err(|_| LiblpError::InvalidTable)?,
            extents: Vec::new(),
        });
        Ok(())
    }

    /// Removes `name` and all of its extents; returns `true` if a partition was removed.
    pub fn remove_partition(&mut self, name: &str) -> bool {
        if let Some(idx) = self.find_partition_index(name) {
            self.partitions.remove(idx);
            return true;
        }
        false
    }

    /// Fallibly clones `self`, returning `LiblpError::OutOfMemory` on allocation failure.
    fn try_clone(&self) -> Result<Self, LiblpError> {
        let mut partitions = Vec::new();
        partitions.try_reserve_exact(self.partitions.len()).map_err(|_| LiblpError::OutOfMemory)?;
        for part in &self.partitions {
            partitions.push(PartitionEntry {
                name: part.name,
                attributes: part.attributes,
                group_index: part.group_index,
                extents: try_clone_slice(&part.extents)?,
            });
        }
        Ok(Self {
            geometry: self.geometry,
            header_flags: self.header_flags,
            partitions,
            groups: try_clone_slice(&self.groups)?,
            block_devices: try_clone_slice(&self.block_devices)?,
            is_ab_device: self.is_ab_device,
        })
    }

    /// Serializes this builder into a v10.2 LP metadata slot inside `out_slot`.
    pub fn export(
        &self,
        hasher: &mut impl HashOps,
        out_slot: &mut [u8],
    ) -> Result<usize, LiblpError> {
        serialize_builder(self, hasher, out_slot)
    }
}
