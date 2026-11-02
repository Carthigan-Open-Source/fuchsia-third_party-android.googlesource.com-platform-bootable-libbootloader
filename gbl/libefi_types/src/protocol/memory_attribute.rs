// Copyright 2026, The Android Open Source Project
//
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at
//
//     http://www.apache.org/licenses/LICENSE-2.0
//
// Unless required by applicable law or agreed to in writing, software
// distributed under the License is distributed on an "AS IS" BASIS,
// WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
// See the License for the specific language governing permissions and
// limitations under the License.

//! Rust client wrapper for
//! [`EFI_MEMORY_ATTRIBUTE_PROTOCOL`](https://uefi.org/specs/UEFI/2.11/37_Secure_Technologies.html#efi-memory-attribute-protocol).

use crate::{
    defs::{
        EfiGuid, EfiMemoryAttribute, EfiMemoryAttributeProtocol, EfiPhysicalAddr,
        EFI_MEMORY_ATTRIBUTE_PROTOCOL_GUID_U64_0, EFI_MEMORY_ATTRIBUTE_PROTOCOL_GUID_U64_1,
    },
    protocol::{efi_call, Client},
    status::EfiResult,
    Identified,
};

impl Identified for EfiMemoryAttributeProtocol {
    const GUID: EfiGuid = EfiGuid::from_u64s(
        EFI_MEMORY_ATTRIBUTE_PROTOCOL_GUID_U64_0,
        EFI_MEMORY_ATTRIBUTE_PROTOCOL_GUID_U64_1,
    );
}

/// Protocol Rust API for `EFI_MEMORY_ATTRIBUTE_PROTOCOL`.
pub trait MemoryAttribute {
    /// Queries memory protection attributes on `[base_address, base_address + length)`.
    ///
    /// Returns `Err(EfiError::NoMapping)` (`EFI_NO_MAPPING`) if attributes are not uniform across
    /// the requested range.
    fn get_memory_attributes(
        &self,
        base_address: EfiPhysicalAddr,
        length: u64,
    ) -> EfiResult<EfiMemoryAttribute>;

    /// Sets memory protection `attributes` on `[base_address, base_address + length)`.
    ///
    /// Misuse (such as setting incompatible attributes on active code, stack, or data pages, or
    /// passing unaligned ranges) can trigger CPU faults and unexpected system resets.
    fn set_memory_attributes(
        &self,
        base_address: EfiPhysicalAddr,
        length: u64,
        attributes: EfiMemoryAttribute,
    ) -> EfiResult<()>;

    /// Clears memory protection `attributes` on `[base_address, base_address + length)`.
    ///
    /// Misuse (such as leaving writable code pages executable on strict NX platforms or passing
    /// unaligned ranges) can trigger CPU faults and unexpected system resets.
    fn clear_memory_attributes(
        &self,
        base_address: EfiPhysicalAddr,
        length: u64,
        attributes: EfiMemoryAttribute,
    ) -> EfiResult<()>;
}

impl MemoryAttribute for Client<EfiMemoryAttributeProtocol> {
    fn get_memory_attributes(
        &self,
        base_address: EfiPhysicalAddr,
        length: u64,
    ) -> EfiResult<EfiMemoryAttribute> {
        let mut attrs = EfiMemoryAttribute(0);
        // SAFETY:
        // * `self.0` points to a valid `EfiMemoryAttributeProtocol` instance.
        // * `&mut attrs` is a valid output pointer for the duration of the call.
        unsafe {
            efi_call!(
                self.0.get_memory_attributes,
                self.0 as *const _ as *mut _,
                base_address,
                length,
                &mut attrs,
            )
        }?;
        Ok(attrs)
    }

    fn set_memory_attributes(
        &self,
        base_address: EfiPhysicalAddr,
        length: u64,
        attributes: EfiMemoryAttribute,
    ) -> EfiResult<()> {
        // SAFETY: `self.0` points to a valid `EfiMemoryAttributeProtocol` instance and scalar
        // arguments are passed by value.
        unsafe {
            efi_call!(
                self.0.set_memory_attributes,
                self.0 as *const _ as *mut _,
                base_address,
                length,
                attributes,
            )
        }
    }

    fn clear_memory_attributes(
        &self,
        base_address: EfiPhysicalAddr,
        length: u64,
        attributes: EfiMemoryAttribute,
    ) -> EfiResult<()> {
        // SAFETY: `self.0` points to a valid `EfiMemoryAttributeProtocol` instance and scalar
        // arguments are passed by value.
        unsafe {
            efi_call!(
                self.0.clear_memory_attributes,
                self.0 as *const _ as *mut _,
                base_address,
                length,
                attributes,
            )
        }
    }
}
