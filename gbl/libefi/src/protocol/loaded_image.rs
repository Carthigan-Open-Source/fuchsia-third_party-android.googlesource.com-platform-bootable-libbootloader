// Copyright 2024, The Android Open Source Project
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

//! Rust wrapper for `EFI_LOADED_IMAGE_PROTOCOL`.

use crate::{
    protocol::{device_path::DevicePathProtocol, Protocol, ProtocolInfo, Requirement},
    versioned_protocol, DeviceHandle,
};
use core::{
    ffi::c_void,
    marker::PhantomData,
    mem::size_of_val,
    ptr::{null_mut, NonNull},
};
use efi_types::{
    protocol::BridgeToRust, EfiGuid, EfiHandle, EfiLoadedImageProtocol, EfiSystemTable, Identified,
    EFI_LOADED_IMAGE_PROTOCOL_REVISION, EFI_MEMORY_TYPE_LOADER_CODE, EFI_MEMORY_TYPE_LOADER_DATA,
};
use liberror::{Error, Result};

/// EFI_LOADED_IMAGE_PROTOCOL
pub struct LoadedImageProtocol;

versioned_protocol!(LoadedImageProtocol, EFI_LOADED_IMAGE_PROTOCOL_REVISION);

impl ProtocolInfo for LoadedImageProtocol {
    type InterfaceType = EfiLoadedImageProtocol;

    const GUID: EfiGuid = EfiLoadedImageProtocol::GUID;

    const REQUIREMENT: Requirement = Requirement::Optional;
}

/// Rust backing data for providing an `EFI_LOADED_IMAGE_PROTOCOL` via
/// [`BootServices::install_protocol_from_rust`](crate::BootServices::install_protocol_from_rust).
pub struct LoadedImageProvider<'a>(EfiLoadedImageProtocol, PhantomData<&'a mut [u16]>);

impl<'a> LoadedImageProvider<'a> {
    /// Creates a [`LoadedImageProvider`] describing an in-memory image.
    ///
    /// `load_options` is exposed as `EFI_LOADED_IMAGE_PROTOCOL.LoadOptions` with
    /// `LoadOptionsSize` set to its byte length (or null/`0` when empty). Callers
    /// should include a trailing NUL (`0u16`) if the target image expects a
    /// NUL-terminated UTF-16 command line.
    ///
    /// # Safety
    ///
    /// The following preconditions must hold for the lifetime of the returned
    /// [`LoadedImageProvider`] and any `EFI_LOADED_IMAGE_PROTOCOL` bridge created from it (e.g.,
    /// until the installed protocol is uninstalled or Boot Services exit):
    ///
    /// * `parent_handle` must be null or a valid `EfiHandle`.
    /// * `system_table` must be non-null, properly aligned, and point to a valid `EfiSystemTable`.
    /// * `image_base` must be non-null, point to a valid memory region of at least `image_size`
    ///   bytes, and not alias any live Rust `&mut` references (or `&` references if UEFI or the
    ///   loaded image writes to it).
    pub unsafe fn new(
        parent_handle: EfiHandle,
        system_table: *mut EfiSystemTable,
        load_options: &'a mut [u16],
        image_base: *mut c_void,
        image_size: u64,
    ) -> Result<Self> {
        let load_options_size = u32::try_from(size_of_val(load_options))?;
        let load_options =
            if load_options.is_empty() { null_mut() } else { load_options.as_mut_ptr().cast() };
        Ok(Self(
            EfiLoadedImageProtocol {
                revision: EFI_LOADED_IMAGE_PROTOCOL_REVISION,
                parent_handle,
                system_table,
                load_options_size,
                load_options,
                image_base,
                image_size,
                image_code_type: EFI_MEMORY_TYPE_LOADER_CODE,
                image_data_type: EFI_MEMORY_TYPE_LOADER_DATA,
                ..Default::default()
            },
            PhantomData,
        ))
    }
}

// SAFETY:
// * `LoadedImageProvider::new` guarantees `parent_handle`, `system_table`, and `image_base`
//   (`image_size` bytes) remain valid for the lifetime of the bridge, and converts `load_options`
//   into a `load_options`/`load_options_size` pair bounded by `'a`.
// * `BridgeToRust::create_bridge` guarantees `rust_impl` outlives the bridge, which implies `'a`
//   outlives the bridge so `load_options` stays valid.
unsafe impl BridgeToRust<LoadedImageProvider<'_>> for EfiLoadedImageProtocol {
    unsafe fn create_bridge(rust_impl: &LoadedImageProvider<'_>) -> Self {
        rust_impl.0
    }
}

impl<'a> Protocol<'a, LoadedImageProtocol> {
    /// Wraps `EFI_LOADED_IMAGE_PROTOCOL.DeviceHandle`.
    pub fn device_handle(&self) -> DeviceHandle {
        DeviceHandle(self.interface().device_handle)
    }

    /// Wraps `EFI_LOADED_IMAGE_PROTOCOL.FilePath`.
    pub fn file_path(&self) -> Result<Protocol<'_, DevicePathProtocol>> {
        // SAFETY: `EFI_LOADED_IMAGE_PROTOCOL.FilePath` (if non-null) points to a
        // `EFI_DEVICE_PATH_PROTOCOL` which outlives the `EFI_LOADED_IMAGE_PROTOCOL` itself.
        Ok(unsafe {
            Protocol::new(
                DeviceHandle::new(null_mut()),
                NonNull::new(self.interface().file_path).ok_or(Error::NotFound)?,
                self.efi_entry,
            )
        })
    }

    /// Returns the `EFI_LOADED_IMAGE_PROTOCOL.image_base` field.
    pub fn image_base(&self) -> usize {
        self.interface().image_base as _
    }

    /// Sets `EFI_LOADED_IMAGE_PROTOCOL.LoadOptions` and `LoadOptionsSize`.
    ///
    /// # Safety
    ///
    /// If `options` is non-null, it must point to valid memory of at least `options_size` bytes
    /// that outlives the loaded image execution.
    pub unsafe fn set_load_options(&mut self, options: *const c_void, options_size: u32) {
        let lip = self.interface_ptr();
        // SAFETY: `lip` is a valid protocol interface pointer.
        // Caller guarantees non-null `options` outlives the loaded image execution.
        unsafe {
            (*lip).load_options = options as *mut _;
            (*lip).load_options_size = options_size;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use libutils::InfallibleCast;

    #[test]
    fn test_loaded_image_provider_load_options_utf16_byte_size() {
        let mut systab = EfiSystemTable::default();
        let mut image = [0u8; 16];
        let mut options = [b'c'.into(), b'o'.into(), b'n'.into(), 0];

        // SAFETY: `systab` and `image` outlive `provider` in this test.
        let provider = unsafe {
            LoadedImageProvider::new(
                null_mut(),
                &mut systab,
                &mut options,
                image.as_mut_ptr().cast(),
                image.len().cast(),
            )
            .unwrap()
        };

        let load_options = provider.0.load_options;
        let load_options_size = provider.0.load_options_size;
        assert_eq!(load_options, options.as_ptr() as *mut c_void);
        assert_eq!(load_options_size, 8);
    }

    #[test]
    fn test_loaded_image_provider_empty_options_uses_null_pointer() {
        let mut systab = EfiSystemTable::default();
        let mut image = [0u8; 16];

        // SAFETY: `systab` and `image` outlive `provider` in this test.
        let provider = unsafe {
            LoadedImageProvider::new(
                null_mut(),
                &mut systab,
                &mut [],
                image.as_mut_ptr().cast(),
                image.len().cast(),
            )
            .unwrap()
        };

        assert!(provider.0.load_options.is_null());
        assert_eq!(provider.0.load_options_size, 0);
    }
}
