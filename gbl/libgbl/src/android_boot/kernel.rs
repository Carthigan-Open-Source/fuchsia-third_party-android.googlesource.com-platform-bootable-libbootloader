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

//! Linux kernel image header attribute parsing for GBL Android boot.

#[allow(unused_imports)]
use crate::constants::{KERNEL_ALIGNMENT, PAGE_SIZE};
use gbl_decompress::decompress_or_copy;
use liberror::Error;
#[cfg(any(feature = "efi_boot_stub", test))]
use libutils::InfallibleCast;

#[cfg(any(target_arch = "aarch64", target_arch = "riscv64"))]
const MISSED_IMAGE_SIZE_ERROR_MSG: &str = "Cannot boot kernel: image_size is unspecified or zero";

#[cfg(target_arch = "aarch64")]
const MISSED_PAGE_SIZE_ERROR_MSG: &str = "Cannot boot kernel: page_size is unspecified";

/// Loaded kernel buffer spanning the full reserved memory region (`..reserved_size`, i.e. raw
/// decompressed payload plus trailing reserved space).
#[cfg_attr(test, derive(Debug))]
pub struct LoadedKernel<'a> {
    buffer: &'a mut [u8],
    attrs: KernelAttributes,
}

impl<'a> LoadedKernel<'a> {
    /// Parses kernel attributes from `buffer[..raw_size]`, validates `reserved_size`, and wraps
    /// the kernel buffer spanning `..attrs.reserved_size`.
    pub(crate) fn new(buffer: &'a mut [u8], raw_size: usize) -> Result<Self, Error> {
        let raw = buffer.get(..raw_size).ok_or(Error::BufferTooSmall(Some(raw_size)))?;
        let attrs = parse_kernel_attributes(raw)?;
        #[cfg(feature = "efi_boot_stub")]
        let attrs = apply_pe_attributes(attrs, buffer, raw_size)?;
        Self::from_attrs(buffer, attrs)
    }

    /// Validates `buffer` spans `attrs.reserved_size` and wraps the kernel region.
    fn from_attrs(buffer: &'a mut [u8], attrs: KernelAttributes) -> Result<Self, Error> {
        debug_assert!(
            attrs.reserved_size >= attrs.raw_size,
            "LoadedKernel::raw() (`..raw_size`) would slice out of bounds",
        );
        let buffer = buffer
            .get_mut(..attrs.reserved_size)
            .ok_or(Error::BufferTooSmall(Some(attrs.reserved_size)))?;
        Ok(Self { buffer, attrs })
    }

    /// Decompresses and loads `kernel` into `load`, validating that `load` spans the kernel's
    /// `reserved_size`.
    pub(crate) fn load(kernel: &[u8], load: &'a mut [u8]) -> Result<Self, Error> {
        let decompressed_size = decompress_or_copy(kernel, load)?;
        Self::new(load, decompressed_size)
    }

    /// Returns a raw pointer to the start of the loaded kernel buffer.
    pub fn as_ptr(&self) -> *const u8 {
        self.buffer.as_ptr()
    }

    /// Returns the raw decompressed kernel image bytes (`..raw_size`).
    pub fn raw(&self) -> &[u8] {
        &self.buffer[..self.attrs.raw_size]
    }

    /// Returns the full reserved kernel memory region (`..reserved_size`).
    pub fn reserved(&self) -> &[u8] {
        self.buffer
    }

    /// Consumes the [`LoadedKernel`] and returns the full reserved mutable kernel memory region
    /// (`..reserved_size`).
    pub fn into_reserved(self) -> &'a mut [u8] {
        self.buffer
    }

    /// Returns the parsed kernel attributes.
    pub(crate) fn attributes(&self) -> &KernelAttributes {
        &self.attrs
    }
}

/// Kernel attributes parsed from the image header.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(crate) struct KernelAttributes {
    /// Raw decompressed size of the kernel image.
    pub(crate) raw_size: usize,
    /// Memory footprint of the kernel region.
    pub(crate) reserved_size: usize,
    /// Alignment page size.
    pub(crate) page_size: usize,
}

/// Validates PE32+ headers and buffer alignment, and expands `attrs.reserved_size` to cover the
/// page-aligned PE32+ `SizeOfImage`.
#[cfg(any(feature = "efi_boot_stub", test))]
fn apply_pe_attributes(
    attrs: KernelAttributes,
    buffer: &[u8],
    raw_size: usize,
) -> Result<KernelAttributes, Error> {
    let pe_image = boot::pe::PeImage::parse(buffer, raw_size)?;
    let pe_attrs = pe_image.attributes();
    let req_align = KERNEL_ALIGNMENT.max(pe_attrs.section_alignment.cast());
    if !buffer.as_ptr().addr().is_multiple_of(req_align) {
        return Err(Error::InvalidAlignment);
    }
    Ok(KernelAttributes {
        reserved_size: attrs
            .reserved_size
            .max(pe_attrs.image_size.cast())
            .checked_next_multiple_of(PAGE_SIZE)
            .ok_or(Error::InvalidInput)?,
        ..attrs
    })
}

/// Parses the kernel image header for the current target architecture.
fn parse_kernel_attributes(kernel: &[u8]) -> Result<KernelAttributes, Error> {
    let raw_size = kernel.len();
    cfg_select! {
        target_arch = "aarch64" => {{
            let h = boot::parse_aarch64(kernel)?;
            let image_size = h.image_size.ok_or(Error::Other(Some(MISSED_IMAGE_SIZE_ERROR_MSG)))?;
            let page_size = h.page_size.ok_or(Error::Other(Some(MISSED_PAGE_SIZE_ERROR_MSG)))?;
            Ok(KernelAttributes {
                raw_size,
                // Account for potential appended payloads so kernel size exceeds header image_size.
                reserved_size: raw_size.max(image_size),
                page_size,
            })
        }}
        target_arch = "riscv64" => {{
            let h = boot::parse_riscv64(kernel)?;
            let image_size = h.image_size.ok_or(Error::Other(Some(MISSED_IMAGE_SIZE_ERROR_MSG)))?;
            Ok(KernelAttributes {
                raw_size,
                // Account for potential appended payloads so kernel size exceeds header image_size.
                reserved_size: raw_size.max(image_size),
                page_size: PAGE_SIZE,
            })
        }}
        _ => Ok(KernelAttributes { raw_size, reserved_size: raw_size, page_size: PAGE_SIZE }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::read_test_data;
    use core::assert_matches;

    #[test]
    fn test_loaded_kernel_new_rejects_out_of_bounds_raw_size() {
        let mut buf = [0u8; 8];

        assert_matches!(LoadedKernel::new(&mut buf, 9), Err(Error::BufferTooSmall(Some(9))));
    }

    #[test]
    fn test_loaded_kernel_load_buffer_too_small() {
        let kernel = read_test_data("android/gki_x86_64_bzimage");
        let mut load = vec![0u8; kernel.len() - 1];

        assert_matches!(
            LoadedKernel::load(&kernel, &mut load),
            Err(Error::BufferTooSmall(Some(n))) if n == kernel.len(),
        );
    }

    #[test]
    fn test_loaded_kernel_load_right_sized_buffer() {
        let kernel = read_test_data("android/gki_x86_64_bzimage");
        let mut load = vec![0u8; kernel.len()];

        let loaded = LoadedKernel::load(&kernel, &mut load).unwrap();

        assert_eq!(loaded.raw(), &kernel[..]);
        assert_eq!(loaded.reserved(), &kernel[..]);
        assert_eq!(
            *loaded.attributes(),
            KernelAttributes {
                raw_size: kernel.len(),
                reserved_size: kernel.len(),
                page_size: PAGE_SIZE,
            }
        );
    }

    #[test]
    fn test_apply_pe_attributes_aligns_reserved_size() {
        let kernel = read_test_data("android/gki_x86_64_bzimage");
        let mut backing = vec![0u8; kernel.len() * 2];
        let buf = libgblutils::aligned_subslice(&mut backing, KERNEL_ALIGNMENT).unwrap();
        buf[..kernel.len()].copy_from_slice(&kernel);
        let base_attrs = KernelAttributes {
            raw_size: kernel.len(),
            reserved_size: kernel.len(),
            page_size: PAGE_SIZE,
        };

        let attrs = apply_pe_attributes(base_attrs, buf, kernel.len()).unwrap();

        assert_eq!(attrs.raw_size, kernel.len());
        assert_eq!(attrs.page_size, PAGE_SIZE);
        assert!(attrs.reserved_size >= kernel.len());
        assert!(attrs.reserved_size.is_multiple_of(PAGE_SIZE));
    }

    #[test]
    fn test_apply_pe_attributes_rejects_misaligned_buffer() {
        let kernel = read_test_data("android/gki_x86_64_bzimage");
        let mut backing = vec![0u8; kernel.len() * 2];
        let aligned = libgblutils::aligned_subslice(&mut backing, KERNEL_ALIGNMENT).unwrap();
        let buf = &mut aligned[1..];
        buf[..kernel.len()].copy_from_slice(&kernel);
        let base_attrs = KernelAttributes {
            raw_size: kernel.len(),
            reserved_size: kernel.len(),
            page_size: PAGE_SIZE,
        };

        assert_matches!(
            apply_pe_attributes(base_attrs, buf, kernel.len()),
            Err(Error::InvalidAlignment)
        );
    }

    #[test]
    fn test_loaded_kernel_from_attrs_trims_to_reserved_size() {
        let expected = [1u8, 2, 3, 4, 0, 0, 0, 0];
        let mut buf = [1u8, 2, 3, 4, 0, 0, 0, 0, 0xaa, 0xaa];
        let attrs = KernelAttributes { raw_size: 4, reserved_size: 8, page_size: PAGE_SIZE };

        let loaded = LoadedKernel::from_attrs(&mut buf, attrs).unwrap();

        assert_eq!(loaded.raw(), &expected[..4]);
        assert_eq!(loaded.reserved(), &expected[..8]);
        assert_eq!(*loaded.attributes(), attrs);
    }

    #[test]
    fn test_loaded_kernel_from_attrs_buffer_too_small() {
        let mut buf = [0u8; 7];
        let attrs = KernelAttributes { raw_size: 4, reserved_size: 8, page_size: PAGE_SIZE };

        assert_matches!(
            LoadedKernel::from_attrs(&mut buf, attrs),
            Err(Error::BufferTooSmall(Some(8))),
        );
    }
}
