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

//! Rust `no_std` library for parsing, validating, mutating, and serializing Android dynamic
//! partition (`super`) metadata.

#![no_std]

extern crate alloc;

mod builder;
mod parser;
mod serializer;
mod validation;

use core::fmt::{Display, Formatter};
use zerocopy::IntoBytes;

pub use builder::{BlockDeviceInfo, MetadataBuilder};
pub use liblp_bindgen::{
    LpMetadataBlockDevice, LpMetadataExtent, LpMetadataGeometry, LpMetadataHeader,
    LpMetadataPartition, LpMetadataPartitionGroup, LpMetadataTableDescriptor,
    LP_BLOCK_DEVICE_SLOT_SUFFIXED, LP_HEADER_FLAG_VIRTUAL_AB_DEVICE, LP_METADATA_GEOMETRY_MAGIC,
    LP_METADATA_GEOMETRY_SIZE, LP_METADATA_HEADER_MAGIC, LP_METADATA_MAJOR_VERSION,
    LP_METADATA_MINOR_VERSION_MAX, LP_PARTITION_ATTRIBUTE_MASK, LP_PARTITION_ATTR_DYNDATA,
    LP_PARTITION_ATTR_READONLY, LP_PARTITION_ATTR_UPDATED, LP_PARTITION_RESERVED_BYTES,
    LP_SECTOR_SIZE, LP_TARGET_TYPE_LINEAR, LP_TARGET_TYPE_ZERO,
};
pub use parser::{
    parse, parse_geometry, parse_geometry_pair, parse_metadata, parse_super_empty_image,
    verify_geometry, verify_metadata, LpMetadata,
};

/// Default GPT partition name holding logical partition metadata and extents.
pub const SUPER_PARTITION_NAME: &str = "super";

/// Default partition group name used when creating ungrouped logical partitions.
pub const DEFAULT_GROUP_NAME: &str = "default";

/// Partition group name reserved by Virtual A/B for copy-on-write snapshot partitions in `super`.
pub const COW_GROUP_NAME: &str = "cow";

/// Maximum length in bytes of a NUL-padded LP metadata partition/group/block-device name.
pub const LP_MAX_NAME_LEN: usize = 36;

pub(crate) const SECTOR_BYTES: u64 = LP_SECTOR_SIZE as u64;

/// Calculates the total size of the metadata area at the start of `super`.
///
/// Returns `LiblpError::InvalidHeader` if the size overflows.
pub fn get_total_metadata_size(metadata_max_size: u32, max_slots: u32) -> Result<u64, LiblpError> {
    let slots_bytes = u64::from(metadata_max_size)
        .checked_mul(u64::from(max_slots))
        .ok_or(LiblpError::InvalidHeader)?;
    let copy_bytes = u64::from(LP_METADATA_GEOMETRY_SIZE)
        .checked_add(slots_bytes)
        .ok_or(LiblpError::InvalidHeader)?;
    let doubled = copy_bytes.checked_mul(2).ok_or(LiblpError::InvalidHeader)?;
    u64::from(LP_PARTITION_RESERVED_BYTES).checked_add(doubled).ok_or(LiblpError::InvalidHeader)
}

/// Possible errors when parsing, mutating, or serializing super partition metadata.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum LiblpError {
    /// Input or output bytes buffer is too small.
    BufferTooSmall,
    /// Invalid magic bytes in header
    InvalidMagic,
    /// Header or geometry contains invalid data
    InvalidHeader,
    /// Metadata version is not supported (GBL requires v10.2).
    UnsupportedVersion,
    /// Checksum verification failed
    InvalidChecksum,
    /// Requested `slot_number` exceeds `geometry.metadata_slot_count`.
    InvalidSlot,
    /// Metadata tables contain invalid descriptors, references, extents, or flags.
    InvalidTable,
    /// Target logical partition does not exist in metadata.
    NotFound,
    /// Target logical partition already exists in metadata.
    AlreadyExists,
    /// A caller-supplied partition name is empty, too long, or contains a NUL byte.
    InvalidName,
    /// Old partitions cannot be imported into the new super layout (wipe needed).
    IncompatibleLayout,
    /// A partition group's `maximum_size`, the free space on the block devices, or
    /// `metadata_max_size` would be exceeded.
    InsufficientSpace,
    /// Heap allocation failed while building or serializing metadata.
    OutOfMemory,
    /// Integer overflow occurred while computing offsets, sector counts, or sizes.
    ArithmeticOverflow,
}

impl Display for LiblpError {
    fn fmt(&self, f: &mut Formatter<'_>) -> core::fmt::Result {
        let msg = match self {
            Self::BufferTooSmall => "LP metadata buffer too small",
            Self::InvalidMagic => "Invalid LP metadata magic",
            Self::InvalidHeader => "Invalid LP metadata header",
            Self::UnsupportedVersion => "Unsupported LP metadata version",
            Self::InvalidChecksum => "LP metadata checksum mismatch",
            Self::InvalidSlot => "Invalid LP metadata slot",
            Self::InvalidTable => "Invalid LP metadata table",
            Self::NotFound => "Logical partition not found",
            Self::AlreadyExists => "Partition already exists",
            Self::InvalidName => "Invalid LP partition name",
            Self::IncompatibleLayout => {
                "Old partitions are not compatible with the new super layout; wipe needed"
            }
            Self::InsufficientSpace => "Insufficient space in LP metadata or partition group",
            Self::OutOfMemory => "Out of memory",
            Self::ArithmeticOverflow => "Arithmetic overflow in LP metadata",
        };
        f.write_str(msg)
    }
}

/// Returns `true` when `name` fits in a NUL-padded LP metadata name field: non-empty, at most
/// [`LP_MAX_NAME_LEN`] bytes, and free of interior NUL bytes.
pub fn is_valid_partition_name(name: &str) -> bool {
    !name.is_empty() && name.len() <= LP_MAX_NAME_LEN && !name.as_bytes().contains(&0)
}

/// An A/B slot, used to classify slot-suffixed partition names.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum AbSlot {
    /// Slot A (`"_a"`).
    A,
    /// Slot B (`"_b"`).
    B,
}

impl AbSlot {
    /// Returns the partition name suffix for this slot (`"_a"` or `"_b"`).
    pub fn suffix(self) -> &'static str {
        match self {
            Self::A => "_a",
            Self::B => "_b",
        }
    }

    /// Returns the other slot.
    pub fn other(self) -> Self {
        match self {
            Self::A => Self::B,
            Self::B => Self::A,
        }
    }
}

/// Mirrors Android `liblp`'s `GetPartitionSlotSuffix`: returns `"_a"` or `"_b"` if `name` is
/// longer than two bytes and ends with it, otherwise `""`.
pub(crate) fn partition_slot_suffix(name: &str) -> &'static str {
    if name.len() <= 2 {
        ""
    } else if name.ends_with("_a") {
        "_a"
    } else if name.ends_with("_b") {
        "_b"
    } else {
        ""
    }
}

pub(crate) fn parse_name(bytes: &[u8]) -> Result<&str, LiblpError> {
    let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    let name = core::str::from_utf8(&bytes[..end]).map_err(|_| LiblpError::InvalidTable)?;
    if name.is_empty() {
        return Err(LiblpError::InvalidTable);
    }
    Ok(name)
}

/// Extracts the UTF-8 name from an [`LpMetadataPartition`] entry.
pub fn partition_name(partition: &LpMetadataPartition) -> Result<&str, LiblpError> {
    parse_name(partition.name.as_bytes())
}

/// Extracts the UTF-8 name from an [`LpMetadataPartitionGroup`] entry.
pub fn group_name(group: &LpMetadataPartitionGroup) -> Result<&str, LiblpError> {
    parse_name(group.name.as_bytes())
}

/// Extracts the physical GPT partition name from an [`LpMetadataBlockDevice`] entry.
pub fn block_device_partition_name(
    block_device: &LpMetadataBlockDevice,
) -> Result<&str, LiblpError> {
    parse_name(block_device.partition_name.as_bytes())
}

/// Returns the byte offset of the primary `LpMetadataGeometry` block inside `super`.
pub const fn get_primary_geometry_offset() -> usize {
    LP_PARTITION_RESERVED_BYTES as usize
}

/// Returns the byte offset of the backup `LpMetadataGeometry` block inside `super`.
pub const fn get_backup_geometry_offset() -> usize {
    get_primary_geometry_offset() + LP_METADATA_GEOMETRY_SIZE as usize
}

/// Returns the combined byte length of the primary and backup geometry blocks (`8192`).
pub const fn get_geometry_region_size() -> usize {
    (LP_METADATA_GEOMETRY_SIZE as usize) * 2
}

const fn get_primary_metadata_base_offset() -> usize {
    get_backup_geometry_offset() + LP_METADATA_GEOMETRY_SIZE as usize
}

fn metadata_slot_offset(metadata_max_size: u32, raw_slot_index: u32) -> Result<usize, LiblpError> {
    let slot_off = u64::from(metadata_max_size)
        .checked_mul(u64::from(raw_slot_index))
        .ok_or(LiblpError::ArithmeticOverflow)?;
    let total = (get_primary_metadata_base_offset() as u64)
        .checked_add(slot_off)
        .ok_or(LiblpError::ArithmeticOverflow)?;
    usize::try_from(total).map_err(|_| LiblpError::ArithmeticOverflow)
}

/// Returns the byte offset of primary metadata slot `slot_number` inside `super`.
///
/// Returns `LiblpError::InvalidSlot` if `slot_number >= geometry.metadata_slot_count`.
pub fn get_primary_metadata_offset(
    geometry: &LpMetadataGeometry,
    slot_number: u32,
) -> Result<usize, LiblpError> {
    if slot_number >= geometry.metadata_slot_count {
        return Err(LiblpError::InvalidSlot);
    }
    metadata_slot_offset(geometry.metadata_max_size, slot_number)
}

/// Returns the byte offset of backup metadata slot `slot_number` inside `super`.
///
/// The backup copies of all `metadata_slot_count` slots follow the primary copies. Returns
/// `LiblpError::InvalidSlot` if `slot_number >= geometry.metadata_slot_count`.
pub fn get_backup_metadata_offset(
    geometry: &LpMetadataGeometry,
    slot_number: u32,
) -> Result<usize, LiblpError> {
    if slot_number >= geometry.metadata_slot_count {
        return Err(LiblpError::InvalidSlot);
    }
    let raw_slot_index = geometry
        .metadata_slot_count
        .checked_add(slot_number)
        .ok_or(LiblpError::ArithmeticOverflow)?;
    metadata_slot_offset(geometry.metadata_max_size, raw_slot_index)
}

/// Trait for sha256 hashing in liblp. Users of liblp can choose their
/// own vendors. The init/update/final sequence will be called multiple
/// times during parsing and serialization.
pub trait HashOps {
    /// Initialize sha256 context, called before any update/final calls
    fn sha256_init(&mut self);
    /// Update sha256 context with data
    fn sha256_update(&mut self, data: &[u8]);
    /// Finalize sha256 and return the digest
    fn sha256_final(&mut self) -> [u8; 32];
}

pub(crate) fn sha256_bytes(data: &[u8], hasher: &mut impl HashOps) -> [u8; 32] {
    hasher.sha256_init();
    hasher.sha256_update(data);
    hasher.sha256_final()
}
