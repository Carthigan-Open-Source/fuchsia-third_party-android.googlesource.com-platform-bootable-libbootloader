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

//! Validation helpers for `parser`.

use core::mem::size_of;

use crate::{
    get_total_metadata_size, LiblpError, LpMetadataBlockDevice, LpMetadataGeometry,
    LpMetadataHeader, LP_SECTOR_SIZE, SECTOR_BYTES,
};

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
