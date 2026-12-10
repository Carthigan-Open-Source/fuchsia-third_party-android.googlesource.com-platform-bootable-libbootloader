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
use zerocopy::ByteSlice;

use crate::{
    block_device_partition_name, group_name,
    parser::LpMetadata,
    partition_name,
    serializer::serialize_builder,
    validation::{
        collect_valid_extents, validate_block_device_sizes, validate_disjoint_linear_extents,
        validate_no_slot_suffixed_block_devices, validate_unique_names,
    },
    HashOps, LiblpError, LpMetadataBlockDevice, LpMetadataExtent, LpMetadataGeometry,
    LpMetadataPartitionGroup, LP_MAX_NAME_LEN,
};

/// Clones `src` into an owned `Vec<T>`, returning `LiblpError::OutOfMemory` on allocation failure.
fn try_clone_slice<T: Copy>(src: &[T]) -> Result<Vec<T>, LiblpError> {
    let mut out = Vec::new();
    out.try_reserve_exact(src.len()).map_err(|_| LiblpError::OutOfMemory)?;
    out.extend_from_slice(src);
    Ok(out)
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

/// Owned, mutable copy of a `super` metadata slot that can be serialized back with [`Self::export`].
#[derive(Debug)]
pub struct MetadataBuilder {
    pub(crate) geometry: LpMetadataGeometry,
    pub(crate) header_flags: u32,
    pub(crate) partitions: Vec<PartitionEntry>,
    pub(crate) groups: Vec<LpMetadataPartitionGroup>,
    pub(crate) block_devices: Vec<LpMetadataBlockDevice>,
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
            let exts = collect_valid_extents(metadata.partition_extents(part)?)?;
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
