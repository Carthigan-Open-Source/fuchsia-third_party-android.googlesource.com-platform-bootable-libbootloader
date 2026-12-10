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

//! Zero-copy, read-only parser for Android dynamic partition (`super`) metadata.

use core::mem::size_of;
use zerocopy::{ByteSlice, FromBytes, Immutable, IntoBytes, KnownLayout, Ref};

use crate::{
    get_backup_geometry_offset, get_backup_metadata_offset, get_geometry_region_size,
    get_primary_geometry_offset, get_primary_metadata_offset, get_total_metadata_size,
    partition_name, sha256_bytes, HashOps, LiblpError, LpMetadataBlockDevice, LpMetadataExtent,
    LpMetadataGeometry, LpMetadataHeader, LpMetadataPartition, LpMetadataPartitionGroup,
    LpMetadataTableDescriptor, LP_METADATA_GEOMETRY_MAGIC, LP_METADATA_GEOMETRY_SIZE,
    LP_METADATA_HEADER_MAGIC, LP_METADATA_MAJOR_VERSION, LP_METADATA_MINOR_VERSION_MAX,
    LP_PARTITION_ATTRIBUTE_MASK, LP_SECTOR_SIZE, LP_TARGET_TYPE_LINEAR, SECTOR_BYTES,
};

/// Represents the parsed metadata of a `super` partition metadata slot.
#[derive(PartialEq, Debug)]
pub struct LpMetadata<B: ByteSlice> {
    /// Validated geometry structure of the `super` partition.
    pub geometry: LpMetadataGeometry,
    /// Validated v10.2 metadata header.
    pub metadata: LpMetadataHeader,
    /// List of logical partitions in this super partition
    pub partitions: Ref<B, [LpMetadataPartition]>,
    /// List of all extents for all logical partitions. LpMetadataPartition
    /// contains indices into this array
    pub extents: Ref<B, [LpMetadataExtent]>,
    /// List of partition groups, referenced by LpMetadataPartition.group_index
    pub groups: Ref<B, [LpMetadataPartitionGroup]>,
    /// Physical block device entries holding logical extents (`block_devices[0]` is `super`).
    pub block_devices: Ref<B, [LpMetadataBlockDevice]>,
}

impl<B: ByteSlice> LpMetadata<B> {
    /// Finds a logical partition entry by its exact UTF-8 name.
    pub fn find_partition(&self, target: &str) -> Option<&LpMetadataPartition> {
        self.partitions.iter().find(|p| partition_name(p).ok() == Some(target))
    }

    /// Returns the slice of [`LpMetadataExtent`] entries belonging to `partition`.
    pub fn partition_extents(
        &self,
        partition: &LpMetadataPartition,
    ) -> Result<&[LpMetadataExtent], LiblpError> {
        let start =
            usize::try_from(partition.first_extent_index).map_err(|_| LiblpError::InvalidTable)?;
        let count = usize::try_from(partition.num_extents).map_err(|_| LiblpError::InvalidTable)?;
        let end = start.checked_add(count).ok_or(LiblpError::InvalidTable)?;
        self.extents.get(start..end).ok_or(LiblpError::InvalidTable)
    }

    /// Computes the logical size in bytes of `partition` across all of its extents.
    pub fn partition_size(&self, partition: &LpMetadataPartition) -> Result<u64, LiblpError> {
        let mut total_sectors = 0u64;
        for ext in self.partition_extents(partition)? {
            total_sectors =
                total_sectors.checked_add(ext.num_sectors).ok_or(LiblpError::ArithmeticOverflow)?;
        }
        total_sectors.checked_mul(SECTOR_BYTES).ok_or(LiblpError::ArithmeticOverflow)
    }

    /// Returns the [`LpMetadataPartitionGroup`] containing `partition`.
    pub fn partition_group(
        &self,
        partition: &LpMetadataPartition,
    ) -> Result<&LpMetadataPartitionGroup, LiblpError> {
        let idx = usize::try_from(partition.group_index).map_err(|_| LiblpError::InvalidTable)?;
        self.groups.get(idx).ok_or(LiblpError::InvalidTable)
    }

    /// Returns the primary `super` block device entry (`block_devices[0]`).
    pub fn super_block_device(&self) -> Result<&LpMetadataBlockDevice, LiblpError> {
        self.block_devices.first().ok_or(LiblpError::InvalidTable)
    }
}

/// Validates geometry fields matching Android `liblp` `ParseGeometry`: `metadata_slot_count`
/// must be non-zero, `metadata_max_size` must be a multiple of `LP_SECTOR_SIZE`, and the total
/// metadata region must not overflow 64 bits. `logical_block_size` is intentionally not checked
/// at parse time.
fn validate_geometry_limits(geometry: &LpMetadataGeometry) -> Result<(), LiblpError> {
    if geometry.metadata_slot_count == 0
        || (geometry.metadata_max_size as usize) < size_of::<LpMetadataHeader>()
        || !geometry.metadata_max_size.is_multiple_of(LP_SECTOR_SIZE)
    {
        return Err(LiblpError::InvalidHeader);
    }
    let _ = get_total_metadata_size(geometry.metadata_max_size, geometry.metadata_slot_count)?;
    Ok(())
}

/// Verifies the geometry structure's magic, size, and checksum.
pub fn verify_geometry<T: ByteSlice>(
    geometry: Ref<T, LpMetadataGeometry>,
    hasher: &mut impl HashOps,
) -> Result<(), LiblpError> {
    if geometry.magic != LP_METADATA_GEOMETRY_MAGIC {
        return Err(LiblpError::InvalidMagic);
    }
    if geometry.struct_size as usize != size_of::<LpMetadataGeometry>() {
        return Err(LiblpError::InvalidHeader);
    }
    let mut geometry_verify = Ref::read(&geometry);
    geometry_verify.checksum.fill(0);
    let digest = sha256_bytes(geometry_verify.as_bytes(), hasher);
    if geometry.checksum != digest {
        return Err(LiblpError::InvalidChecksum);
    }
    validate_geometry_limits(&geometry_verify)
}

/// Verifies the metadata header's magic, version, size, and checksum.
pub fn verify_metadata<T: ByteSlice>(
    metadata: Ref<T, LpMetadataHeader>,
    hasher: &mut impl HashOps,
) -> Result<(), LiblpError> {
    if metadata.magic != LP_METADATA_HEADER_MAGIC {
        return Err(LiblpError::InvalidMagic);
    }
    if u32::from(metadata.major_version) != LP_METADATA_MAJOR_VERSION
        || u32::from(metadata.minor_version) != LP_METADATA_MINOR_VERSION_MAX
    {
        return Err(LiblpError::UnsupportedVersion);
    }
    if metadata.header_size as usize != size_of::<LpMetadataHeader>() {
        return Err(LiblpError::InvalidHeader);
    }
    let mut metadata_verify = Ref::read(&metadata);
    metadata_verify.header_checksum.fill(0);
    let bytes: &[u8; size_of::<LpMetadataHeader>()] = zerocopy::transmute_ref!(&metadata_verify);
    let digest = sha256_bytes(bytes, hasher);
    if metadata.header_checksum != digest {
        return Err(LiblpError::InvalidChecksum);
    }
    Ok(())
}

/// Parses and validates primary or backup geometry from an 8 KiB geometry pair buffer read from
/// `super` at [`get_primary_geometry_offset`].
pub fn parse_geometry_pair(
    geometry_pair: &[u8],
    hasher: &mut impl HashOps,
) -> Result<LpMetadataGeometry, LiblpError> {
    let backup_rel = LP_METADATA_GEOMETRY_SIZE as usize;
    if geometry_pair.len() < get_geometry_region_size() {
        return Err(LiblpError::BufferTooSmall);
    }
    let geometry = parse_geometry_block(geometry_pair, hasher)
        .or_else(|_| parse_geometry_block(&geometry_pair[backup_rel..], hasher))?;
    Ok(Ref::read(&geometry))
}

/// Parses the primary or backup geometry from a buffer starting at byte 0 of `super`.
pub fn parse_geometry<'a>(
    buffer: &'a [u8],
    hasher: &mut impl HashOps,
) -> Result<Ref<&'a [u8], LpMetadataGeometry>, LiblpError> {
    let primary = buffer.get(get_primary_geometry_offset()..).ok_or(LiblpError::BufferTooSmall)?;
    parse_geometry_block(primary, hasher).or_else(|_| {
        let backup =
            buffer.get(get_backup_geometry_offset()..).ok_or(LiblpError::BufferTooSmall)?;
        parse_geometry_block(backup, hasher)
    })
}

/// Parses and verifies a single geometry block at the start of `buffer`.
fn parse_geometry_block<'a>(
    buffer: &'a [u8],
    hasher: &mut impl HashOps,
) -> Result<Ref<&'a [u8], LpMetadataGeometry>, LiblpError> {
    let (geometry, _) = Ref::<_, LpMetadataGeometry>::from_prefix(buffer)
        .map_err(|_| LiblpError::BufferTooSmall)?;
    verify_geometry(geometry, hasher)?;
    Ok(geometry)
}

struct ParseMetadataResult<'a> {
    metadata: LpMetadataHeader,
    table_buffer: &'a [u8],
}

fn parse_header<'a>(
    slot_buffer: &'a [u8],
    metadata_max_size: u32,
    hasher: &mut impl HashOps,
) -> Result<ParseMetadataResult<'a>, LiblpError> {
    let (header, _) = Ref::<_, LpMetadataHeader>::from_prefix(slot_buffer)
        .map_err(|_| LiblpError::BufferTooSmall)?;
    verify_metadata(header, hasher)?;
    let header_size = size_of::<LpMetadataHeader>();
    let tables_size = usize::try_from(header.tables_size).map_err(|_| LiblpError::InvalidHeader)?;
    let max_size = usize::try_from(metadata_max_size).map_err(|_| LiblpError::InvalidHeader)?;
    let total_size = header_size.checked_add(tables_size).ok_or(LiblpError::InvalidHeader)?;
    if total_size > max_size {
        return Err(LiblpError::InvalidHeader);
    }
    let table_buffer =
        slot_buffer.get(header_size..total_size).ok_or(LiblpError::BufferTooSmall)?;
    let digest = sha256_bytes(table_buffer, hasher);
    if digest != header.tables_checksum {
        return Err(LiblpError::InvalidChecksum);
    }
    Ok(ParseMetadataResult { metadata: Ref::read(&header), table_buffer })
}

fn parse_table<T>(
    all_tables: &[u8],
    desc: LpMetadataTableDescriptor,
) -> Result<Ref<&[u8], [T]>, LiblpError>
where
    T: FromBytes + Immutable + KnownLayout,
{
    if usize::try_from(desc.entry_size).ok() != Some(size_of::<T>()) {
        return Err(LiblpError::InvalidTable);
    }
    let offset = usize::try_from(desc.offset).map_err(|_| LiblpError::InvalidTable)?;
    let count = usize::try_from(desc.num_entries).map_err(|_| LiblpError::InvalidTable)?;
    let table_data = all_tables.get(offset..).ok_or(LiblpError::InvalidTable)?;
    let (table, _) = Ref::<_, [T]>::from_prefix_with_elems(table_data, count)
        .map_err(|_| LiblpError::InvalidTable)?;
    Ok(table)
}

/// Builds an [`LpMetadata`] view over `raw.table_buffer` and checks that:
///
/// - each table descriptor's `entry_size` matches its struct and the table lies within the
///   tables buffer;
/// - there is at least one block device, and the metadata region fits before the `super` block
///   device's `first_logical_sector`;
/// - partition attributes only use known `LP_PARTITION_ATTR_*` bits, and each partition's
///   extent range and group index lie within the extent and group tables;
/// - every `LP_TARGET_TYPE_LINEAR` extent references an existing block device.
///
/// Like Android `liblp`'s `reader.cpp`, this does not check names, `LINEAR` extent sector bounds,
/// `ZERO` extent target data, or extent target types.
fn build_and_validate_metadata<'a>(
    geometry: LpMetadataGeometry,
    raw: ParseMetadataResult<'a>,
) -> Result<LpMetadata<&'a [u8]>, LiblpError> {
    let header = raw.metadata;
    let table_buffer = raw.table_buffer;

    let partitions: Ref<_, [LpMetadataPartition]> = parse_table(table_buffer, header.partitions)?;
    let extents: Ref<_, [LpMetadataExtent]> = parse_table(table_buffer, header.extents)?;
    let groups: Ref<_, [LpMetadataPartitionGroup]> = parse_table(table_buffer, header.groups)?;
    let block_devices: Ref<_, [LpMetadataBlockDevice]> =
        parse_table(table_buffer, header.block_devices)?;

    let super_device = block_devices.first().ok_or(LiblpError::InvalidTable)?;
    let metadata_region =
        get_total_metadata_size(geometry.metadata_max_size, geometry.metadata_slot_count)?;
    let first_logical_byte = super_device
        .first_logical_sector
        .checked_mul(SECTOR_BYTES)
        .ok_or(LiblpError::InvalidTable)?;
    if metadata_region > first_logical_byte {
        return Err(LiblpError::InvalidTable);
    }

    for part in partitions.iter() {
        if (part.attributes & !LP_PARTITION_ATTRIBUTE_MASK) != 0 {
            return Err(LiblpError::InvalidTable);
        }
        let ext_end = part
            .first_extent_index
            .checked_add(part.num_extents)
            .ok_or(LiblpError::InvalidTable)?;
        if ext_end > header.extents.num_entries || part.group_index >= header.groups.num_entries {
            return Err(LiblpError::InvalidTable);
        }
    }

    for ext in extents.iter() {
        if ext.target_type == LP_TARGET_TYPE_LINEAR {
            let dev_idx =
                usize::try_from(ext.target_source).map_err(|_| LiblpError::InvalidTable)?;
            if dev_idx >= block_devices.len() {
                return Err(LiblpError::InvalidTable);
            }
        }
    }

    Ok(LpMetadata { geometry, metadata: header, partitions, extents, groups, block_devices })
}

/// Parses and validates a single LP metadata slot buffer against a previously parsed `geometry`.
pub fn parse_metadata<'a>(
    geometry: &LpMetadataGeometry,
    slot_buffer: &'a [u8],
    hasher: &mut impl HashOps,
) -> Result<LpMetadata<&'a [u8]>, LiblpError> {
    validate_geometry_limits(geometry)?;
    parse_metadata_slot(geometry, slot_buffer, hasher)
}

/// [`parse_metadata`] for a `geometry` whose limits have already been validated.
fn parse_metadata_slot<'a>(
    geometry: &LpMetadataGeometry,
    slot_buffer: &'a [u8],
    hasher: &mut impl HashOps,
) -> Result<LpMetadata<&'a [u8]>, LiblpError> {
    let raw = parse_header(slot_buffer, geometry.metadata_max_size, hasher)?;
    build_and_validate_metadata(*geometry, raw)
}

/// Parses LP metadata slot `slot_number` (falling back from primary to backup) from a buffer
/// starting at byte 0 of `super`.
pub fn parse<'a>(
    buffer: &'a [u8],
    slot_number: u32,
    hasher: &mut impl HashOps,
) -> Result<LpMetadata<&'a [u8]>, LiblpError> {
    let geometry_ref = parse_geometry(buffer, hasher)?;
    let geometry = Ref::read(&geometry_ref);
    let max_size =
        usize::try_from(geometry.metadata_max_size).map_err(|_| LiblpError::InvalidHeader)?;
    let primary_offset = get_primary_metadata_offset(&geometry, slot_number)?;
    if let Some(tail) = buffer.get(primary_offset..) {
        let primary_slice = &tail[..core::cmp::min(tail.len(), max_size)];
        if let Ok(meta) = parse_metadata_slot(&geometry, primary_slice, hasher) {
            return Ok(meta);
        }
    }
    let backup_offset = get_backup_metadata_offset(&geometry, slot_number)?;
    let tail = buffer.get(backup_offset..).ok_or(LiblpError::BufferTooSmall)?;
    let backup_slice = &tail[..core::cmp::min(tail.len(), max_size)];
    parse_metadata_slot(&geometry, backup_slice, hasher)
}
