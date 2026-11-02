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

//! 64-bit PE/COFF (PE32+) header parser and BSS zeroing for in-place Linux EFI stub execution.

use core::{mem::size_of, ops::Range};
use liberror::{Error, Result};
use libutils::InfallibleCast;
use static_assertions::const_assert_eq;
use zerocopy::{FromBytes, Immutable, IntoBytes, KnownLayout, Unaligned};

const DOS_MAGIC: [u8; 2] = *b"MZ";
const PE_MAGIC: [u8; 4] = *b"PE\0\0";
const PE32_PLUS_MAGIC: u16 = 0x020b;

#[allow(dead_code)]
const IMAGE_FILE_MACHINE_AMD64: u16 = 0x8664;
#[allow(dead_code)]
const IMAGE_FILE_MACHINE_ARM64: u16 = 0xaa64;

const IMAGE_FILE_RELOCS_STRIPPED: u16 = 0x0001;
const IMAGE_FILE_EXECUTABLE_IMAGE: u16 = 0x0002;
const IMAGE_FILE_DLL: u16 = 0x2000;
const IMAGE_SUBSYSTEM_EFI_APPLICATION: u16 = 10;
const IMAGE_DIRECTORY_ENTRY_BASERELOC: usize = 5;
const PE_MIN_SECTION_ALIGNMENT: u32 = 4096;

const IMAGE_SCN_MEM_EXECUTE: u32 = 0x2000_0000;
const IMAGE_SCN_MEM_WRITE: u32 = 0x8000_0000;

#[repr(C, packed)]
#[derive(Debug, Immutable, FromBytes, IntoBytes, KnownLayout, Unaligned)]
struct DosHeader {
    magic: [u8; 2],
    _reserved: [u8; 58],
    e_lfanew: u32,
}
const_assert_eq!(size_of::<DosHeader>(), 64);

#[repr(C, packed)]
#[derive(Debug, Immutable, FromBytes, IntoBytes, KnownLayout, Unaligned)]
struct PeHeader {
    magic: [u8; 4],
    machine: u16,
    number_of_sections: u16,
    time_date_stamp: u32,
    pointer_to_symbol_table: u32,
    number_of_symbols: u32,
    size_of_optional_header: u16,
    characteristics: u16,
}
const_assert_eq!(size_of::<PeHeader>(), 24);

#[repr(C, packed)]
#[derive(Debug, Immutable, FromBytes, IntoBytes, KnownLayout, Unaligned)]
struct Pe32PlusOptionalHeader {
    magic: u16,
    major_linker_version: u8,
    minor_linker_version: u8,
    size_of_code: u32,
    size_of_initialized_data: u32,
    size_of_uninitialized_data: u32,
    address_of_entry_point: u32,
    base_of_code: u32,
    image_base: u64,
    section_alignment: u32,
    file_alignment: u32,
    major_operating_system_version: u16,
    minor_operating_system_version: u16,
    major_image_version: u16,
    minor_image_version: u16,
    major_subsystem_version: u16,
    minor_subsystem_version: u16,
    win32_version_value: u32,
    size_of_image: u32,
    size_of_headers: u32,
    check_sum: u32,
    subsystem: u16,
    dll_characteristics: u16,
    size_of_stack_reserve: u64,
    size_of_stack_commit: u64,
    size_of_heap_reserve: u64,
    size_of_heap_commit: u64,
    loader_flags: u32,
    number_of_rva_and_sizes: u32,
}
const_assert_eq!(size_of::<Pe32PlusOptionalHeader>(), 112);

#[repr(C, packed)]
#[derive(Clone, Debug, Immutable, FromBytes, IntoBytes, KnownLayout, Unaligned)]
struct PeDataDirectory {
    virtual_address: u32,
    size: u32,
}
const_assert_eq!(size_of::<PeDataDirectory>(), 8);

/// PE/COFF section header (`IMAGE_SECTION_HEADER`).
#[repr(C, packed)]
#[derive(Debug, Immutable, FromBytes, IntoBytes, KnownLayout, Unaligned)]
pub struct PeSectionHeader {
    name: [u8; 8],
    /// Section in-memory size (`VirtualSize`).
    pub virtual_size: u32,
    /// Section virtual address offset from image base (`VirtualAddress`).
    pub virtual_address: u32,
    size_of_raw_data: u32,
    pointer_to_raw_data: u32,
    pointer_to_relocations: u32,
    pointer_to_linenumbers: u32,
    number_of_relocations: u16,
    number_of_linenumbers: u16,
    characteristics: u32,
}
const_assert_eq!(size_of::<PeSectionHeader>(), 40);

impl PeSectionHeader {
    /// Returns whether `IMAGE_SCN_MEM_EXECUTE` is set on this section.
    pub fn is_executable(&self) -> bool {
        (self.characteristics & IMAGE_SCN_MEM_EXECUTE) != 0
    }

    /// Returns whether `IMAGE_SCN_MEM_WRITE` is set on this section.
    pub fn is_writable(&self) -> bool {
        (self.characteristics & IMAGE_SCN_MEM_WRITE) != 0
    }
}

/// Attributes parsed from a 64-bit PE/COFF (PE32+) image.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct PeAttributes {
    /// COFF machine type (`Machine`).
    pub machine: u16,
    /// Relative virtual address (RVA) of the entry point (`AddressOfEntryPoint`).
    pub entry_point_rva: u32,
    /// Memory footprint of the loaded image (`SizeOfImage`).
    pub image_size: u32,
    /// Section alignment (`SectionAlignment`).
    pub section_alignment: u32,
    /// Combined size of DOS, PE/COFF, and section headers (`SizeOfHeaders`).
    pub size_of_headers: u32,
}

fn parse_pe_headers(image: &[u8]) -> Result<(PeAttributes, Range<usize>)> {
    let (dos_hdr, _) = DosHeader::ref_from_prefix(image)
        .map_err(|_| Error::BufferTooSmall(Some(size_of::<DosHeader>())))?;
    if dos_hdr.magic != DOS_MAGIC {
        return Err(Error::BadMagic);
    }

    let pe_offset = dos_hdr.e_lfanew.cast();
    let pe_end = pe_offset + size_of::<PeHeader>();
    let pe_slice = image.get(pe_offset..).ok_or(Error::BufferTooSmall(Some(pe_end)))?;
    let (pe_hdr, opt_and_rest) =
        PeHeader::ref_from_prefix(pe_slice).map_err(|_| Error::BufferTooSmall(Some(pe_end)))?;
    if pe_hdr.magic != PE_MAGIC {
        return Err(Error::BadMagic);
    }
    if (pe_hdr.characteristics & IMAGE_FILE_EXECUTABLE_IMAGE) == 0
        || (pe_hdr.characteristics & IMAGE_FILE_DLL) != 0
    {
        return Err(Error::Unsupported);
    }
    // In-place execution cannot relocate a fixed-address image stripped of relocation info.
    if (pe_hdr.characteristics & IMAGE_FILE_RELOCS_STRIPPED) != 0 {
        return Err(Error::Unsupported);
    }

    let opt_hdr_size: usize = pe_hdr.size_of_optional_header.into();
    if opt_hdr_size < size_of::<Pe32PlusOptionalHeader>() {
        return Err(Error::InvalidInput);
    }

    let opt_end = pe_end + opt_hdr_size;
    let opt_slice = opt_and_rest.get(..opt_hdr_size).ok_or(Error::BufferTooSmall(Some(opt_end)))?;
    let (opt_hdr, data_dirs_bytes) = Pe32PlusOptionalHeader::ref_from_prefix(opt_slice)
        .map_err(|_| Error::BufferTooSmall(Some(opt_end)))?;
    if opt_hdr.magic != PE32_PLUS_MAGIC {
        return Err(Error::UnsupportedVersion);
    }
    if opt_hdr.subsystem != IMAGE_SUBSYSTEM_EFI_APPLICATION {
        return Err(Error::Unsupported);
    }

    // Kernel buffer placement requires page-granularity power-of-two `SectionAlignment`.
    let section_alignment = opt_hdr.section_alignment;
    if section_alignment < PE_MIN_SECTION_ALIGNMENT || !section_alignment.is_power_of_two() {
        return Err(Error::InvalidAlignment);
    }

    let image_size = opt_hdr.size_of_image;
    let size_of_headers = opt_hdr.size_of_headers;
    if size_of_headers.cast() > image.len() {
        return Err(Error::BufferTooSmall(Some(size_of_headers.cast())));
    }

    let entry_point_rva = opt_hdr.address_of_entry_point;

    // In-place execution does not apply COFF `.reloc` fixups; require empty base relocations.
    let num_rva = opt_hdr.number_of_rva_and_sizes.cast();
    let data_dirs_len = num_rva * size_of::<PeDataDirectory>();
    if data_dirs_len > data_dirs_bytes.len() {
        return Err(Error::InvalidInput);
    }
    if num_rva > IMAGE_DIRECTORY_ENTRY_BASERELOC {
        let reloc_off = IMAGE_DIRECTORY_ENTRY_BASERELOC * size_of::<PeDataDirectory>();
        let (base_reloc, _) = PeDataDirectory::ref_from_prefix(&data_dirs_bytes[reloc_off..])
            .map_err(|_| Error::InvalidInput)?;
        if base_reloc.size != 0 {
            return Err(Error::Unsupported);
        }
    }

    // Section table must fall within `SizeOfHeaders` (which also ensures `size_of_headers > 0`).
    let num_sections: usize = pe_hdr.number_of_sections.into();
    let sec_table_end = opt_end + num_sections * size_of::<PeSectionHeader>();
    if sec_table_end > size_of_headers.cast() {
        return Err(Error::InvalidInput);
    }
    let sec_range = opt_end..sec_table_end;
    let sections = <[PeSectionHeader]>::ref_from_bytes(&image[sec_range.clone()])
        .map_err(|_| Error::InvalidInput)?;

    let (entry_in_exec_section, _) = sections.iter().try_fold(
        (false, size_of_headers),
        |(entry_in_exec_section, prev_end), sec| {
            // Enforce W^X: reject sections that are both writable and executable.
            if sec.is_executable() && sec.is_writable() {
                return Err(Error::InvalidInput);
            }
            // Per the PE/COFF spec, image section VAs must be in ascending order. Checking against
            // `prev_end` (initialized to `SizeOfHeaders`) rejects header/section overlaps and
            // out-of-order section headers in one pass.
            if sec.virtual_address < prev_end {
                return Err(Error::InvalidInput);
            }
            // Keep section boundaries aligned to `SectionAlignment` so page-level permission
            // remapping never shares a page across sections with conflicting permissions.
            if !sec.virtual_address.is_multiple_of(section_alignment) {
                return Err(Error::InvalidAlignment);
            }
            // Keep `zero_bss()` and section remapping within `SizeOfImage`.
            let sec_span = sec.virtual_size.max(sec.size_of_raw_data);
            let sec_end = sec.virtual_address.checked_add(sec_span).ok_or(Error::InvalidInput)?;
            if sec_end > image_size {
                return Err(Error::InvalidInput);
            }
            if sec.size_of_raw_data > 0 {
                // Zero-copy in-place execution requires 1:1 file-to-virtual section offsets.
                if sec.virtual_address != sec.pointer_to_raw_data {
                    return Err(Error::Unsupported);
                }
                let raw_end = (sec.pointer_to_raw_data + sec.size_of_raw_data).cast();
                if raw_end > image.len() {
                    return Err(Error::BufferTooSmall(Some(raw_end)));
                }
            }
            let exec_end = sec.virtual_address + sec.virtual_size.min(sec.size_of_raw_data);
            let entry_in_exec_section = entry_in_exec_section
                || (sec.is_executable()
                    && (sec.virtual_address..exec_end).contains(&entry_point_rva));
            Ok((entry_in_exec_section, sec_end))
        },
    )?;
    if !entry_in_exec_section {
        return Err(Error::InvalidInput);
    }

    let attrs = PeAttributes {
        machine: pe_hdr.machine,
        entry_point_rva,
        image_size,
        section_alignment,
        size_of_headers,
    };
    Ok((attrs, sec_range))
}

/// Validated 64-bit PE/COFF (PE32+) image handle wrapping the backing buffer, parsed header
/// attributes, and validated section table range.
#[cfg_attr(test, derive(Debug, PartialEq, Eq))]
pub struct PeImage<T> {
    buffer: T,
    attrs: PeAttributes,
    sec_range: Range<usize>,
}

impl<T: AsRef<[u8]>> PeImage<T> {
    /// Parses and validates a 64-bit PE/COFF (PE32+) Linux kernel image in `buffer[..raw_size]`
    /// and returns a [`PeImage`] handle wrapping `buffer`.
    pub fn parse(buffer: T, raw_size: usize) -> Result<Self> {
        let pe = Self::parse_any_arch(buffer, raw_size)?;
        match pe.attributes().machine {
            #[cfg(target_arch = "aarch64")]
            IMAGE_FILE_MACHINE_ARM64 => Ok(pe),
            #[cfg(target_arch = "x86_64")]
            IMAGE_FILE_MACHINE_AMD64 => Ok(pe),
            _ => Err(Error::Unsupported),
        }
    }

    fn parse_any_arch(buffer: T, raw_size: usize) -> Result<Self> {
        let raw = buffer.as_ref().get(..raw_size).ok_or(Error::BufferTooSmall(Some(raw_size)))?;
        let (attrs, sec_range) = parse_pe_headers(raw)?;
        let image_size = attrs.image_size.cast();
        if buffer.as_ref().len() < image_size {
            return Err(Error::BufferTooSmall(Some(image_size)));
        }
        Ok(Self { buffer, attrs, sec_range })
    }

    /// Returns the parsed PE32+ header attributes.
    pub fn attributes(&self) -> &PeAttributes {
        &self.attrs
    }

    /// Returns the underlying image buffer.
    pub fn buffer(&self) -> &[u8] {
        self.buffer.as_ref()
    }

    /// Returns an iterator over the PE sections.
    pub fn sections(&self) -> impl Iterator<Item = &PeSectionHeader> {
        <[PeSectionHeader]>::ref_from_bytes(&self.buffer.as_ref()[self.sec_range.clone()])
            .unwrap_or(&[])
            .iter()
    }
}

impl<T: AsMut<[u8]>> PeImage<T> {
    /// Zeroes per-section uninitialized BSS tails (`VirtualSize > SizeOfRawData`) across the full
    /// loaded image region (`..image_size`).
    pub fn zero_bss(&mut self) -> Result<()> {
        let image_buf = self.buffer.as_mut();
        for off in self.sec_range.clone().step_by(size_of::<PeSectionHeader>()) {
            let chunk = &image_buf[off..off + size_of::<PeSectionHeader>()];
            let (sec, _) =
                PeSectionHeader::ref_from_prefix(chunk).map_err(|_| Error::InvalidInput)?;
            if sec.virtual_size > sec.size_of_raw_data {
                let bss_start = (sec.virtual_address + sec.size_of_raw_data).cast();
                let bss_end = (sec.virtual_address + sec.virtual_size).cast();
                image_buf[bss_start..bss_end].fill(0);
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::assert_matches;
    use zerocopy::FromZeros;

    const IMAGE_SCN_MEM_READ: u32 = 0x4000_0000;
    const IMAGE_FILE_LARGE_ADDRESS_AWARE: u16 = 0x0020;

    const TEST_LOADED_IMAGE_SIZE: u32 = 0x5000;
    const TEST_PE_HEADER_OFFSET: usize = size_of::<DosHeader>();
    const TEST_NUM_SECTIONS: usize = 3;
    const TEST_NUM_RVA_AND_SIZES: usize = 6;
    const TEST_OPT_HEADER_SIZE: usize =
        size_of::<Pe32PlusOptionalHeader>() + TEST_NUM_RVA_AND_SIZES * size_of::<PeDataDirectory>();

    const TEST_SECTION_ALIGNMENT: u32 = 0x1000;
    const TEST_FILE_ALIGNMENT: u32 = 0x0200;
    const TEST_SIZE_OF_HEADERS: u32 = 0x1000;
    const TEST_ENTRY_POINT_RVA: u32 = 0x1080;
    const TEST_TEXT_RVA: u32 = 0x1000;
    const TEST_TEXT_SIZE: u32 = 0x1000;
    const TEST_DATA_RVA: u32 = 0x2000;
    const TEST_DATA_VIRTUAL_SIZE: u32 = 0x2000;
    const TEST_DATA_RAW_SIZE: u32 = 0x1000;
    const TEST_BSS_RVA: u32 = 0x4000;
    const TEST_BSS_SIZE: u32 = 0x1000;

    struct TestPeImage {
        dos: DosHeader,
        pe: PeHeader,
        opt: Pe32PlusOptionalHeader,
        data_dirs: [PeDataDirectory; TEST_NUM_RVA_AND_SIZES],
        sections: [PeSectionHeader; TEST_NUM_SECTIONS],
    }

    impl Default for TestPeImage {
        fn default() -> Self {
            Self {
                dos: DosHeader {
                    magic: DOS_MAGIC,
                    e_lfanew: TEST_PE_HEADER_OFFSET as u32,
                    ..FromZeros::new_zeroed()
                },
                pe: PeHeader {
                    magic: PE_MAGIC,
                    machine: IMAGE_FILE_MACHINE_AMD64,
                    number_of_sections: TEST_NUM_SECTIONS as u16,
                    size_of_optional_header: TEST_OPT_HEADER_SIZE as u16,
                    characteristics: IMAGE_FILE_EXECUTABLE_IMAGE | IMAGE_FILE_LARGE_ADDRESS_AWARE,
                    ..FromZeros::new_zeroed()
                },
                opt: Pe32PlusOptionalHeader {
                    magic: PE32_PLUS_MAGIC,
                    address_of_entry_point: TEST_ENTRY_POINT_RVA,
                    base_of_code: TEST_TEXT_RVA,
                    section_alignment: TEST_SECTION_ALIGNMENT,
                    file_alignment: TEST_FILE_ALIGNMENT,
                    size_of_image: TEST_LOADED_IMAGE_SIZE,
                    size_of_headers: TEST_SIZE_OF_HEADERS,
                    subsystem: IMAGE_SUBSYSTEM_EFI_APPLICATION,
                    number_of_rva_and_sizes: TEST_NUM_RVA_AND_SIZES as u32,
                    ..FromZeros::new_zeroed()
                },
                data_dirs: std::array::repeat(PeDataDirectory::new_zeroed()),
                sections: [
                    PeSectionHeader {
                        name: *b".text\0\0\0",
                        virtual_size: TEST_TEXT_SIZE,
                        virtual_address: TEST_TEXT_RVA,
                        size_of_raw_data: TEST_TEXT_SIZE,
                        pointer_to_raw_data: TEST_TEXT_RVA,
                        characteristics: IMAGE_SCN_MEM_READ | IMAGE_SCN_MEM_EXECUTE,
                        ..FromZeros::new_zeroed()
                    },
                    PeSectionHeader {
                        name: *b".data\0\0\0",
                        virtual_size: TEST_DATA_VIRTUAL_SIZE,
                        virtual_address: TEST_DATA_RVA,
                        size_of_raw_data: TEST_DATA_RAW_SIZE,
                        pointer_to_raw_data: TEST_DATA_RVA,
                        characteristics: IMAGE_SCN_MEM_READ | IMAGE_SCN_MEM_WRITE,
                        ..FromZeros::new_zeroed()
                    },
                    PeSectionHeader {
                        name: *b".bss\0\0\0\0",
                        virtual_size: TEST_BSS_SIZE,
                        virtual_address: TEST_BSS_RVA,
                        size_of_raw_data: 0,
                        pointer_to_raw_data: 0,
                        characteristics: IMAGE_SCN_MEM_READ | IMAGE_SCN_MEM_WRITE,
                        ..FromZeros::new_zeroed()
                    },
                ],
            }
        }
    }

    impl TestPeImage {
        fn to_bytes(&self) -> Vec<u8> {
            let mut buf = Vec::with_capacity(TEST_LOADED_IMAGE_SIZE as usize);
            buf.extend_from_slice(self.dos.as_bytes());
            buf.extend_from_slice(self.pe.as_bytes());
            buf.extend_from_slice(self.opt.as_bytes());
            buf.extend_from_slice(self.data_dirs.as_bytes());
            buf.extend_from_slice(self.sections.as_bytes());
            buf.resize(TEST_LOADED_IMAGE_SIZE as usize, 0);
            buf
        }
    }

    #[test]
    fn test_pe_valid_amd64_header_and_sections() {
        let buf = TestPeImage::default().to_bytes();

        let pe = PeImage::parse_any_arch(&buf, buf.len()).unwrap();
        let sections: Vec<&PeSectionHeader> = pe.sections().collect();

        assert_eq!(
            *pe.attributes(),
            PeAttributes {
                machine: IMAGE_FILE_MACHINE_AMD64,
                entry_point_rva: TEST_ENTRY_POINT_RVA,
                image_size: TEST_LOADED_IMAGE_SIZE,
                section_alignment: TEST_SECTION_ALIGNMENT,
                size_of_headers: TEST_SIZE_OF_HEADERS,
            }
        );
        assert_eq!(sections.len(), TEST_NUM_SECTIONS);
        assert!(sections[0].is_executable() && !sections[0].is_writable());
        assert!(!sections[1].is_executable() && sections[1].is_writable());
        assert!(!sections[2].is_executable() && sections[2].is_writable());
    }

    #[test]
    fn test_pe_rejects_wrong_machine() {
        let mut img = TestPeImage::default();
        img.pe.machine = 0;
        let buf = img.to_bytes();

        let res = PeImage::parse(&buf, buf.len());

        assert_matches!(res, Err(Error::Unsupported));
    }

    #[test]
    fn test_pe_rejects_relocs_stripped() {
        let mut img = TestPeImage::default();
        img.pe.characteristics |= IMAGE_FILE_RELOCS_STRIPPED;
        let buf = img.to_bytes();

        let res = PeImage::parse_any_arch(&buf, buf.len());

        assert_matches!(res, Err(Error::Unsupported));
    }

    #[test]
    fn test_pe_rejects_non_empty_base_reloc() {
        let mut img = TestPeImage::default();
        img.data_dirs[IMAGE_DIRECTORY_ENTRY_BASERELOC].size = 0x20;
        let buf = img.to_bytes();

        let res = PeImage::parse_any_arch(&buf, buf.len());

        assert_matches!(res, Err(Error::Unsupported));
    }

    #[test]
    fn test_pe_rejects_buffer_smaller_than_image_size() {
        let mut buf = TestPeImage::default().to_bytes();
        buf.truncate((TEST_DATA_RVA + TEST_DATA_RAW_SIZE) as usize);

        assert_matches!(
            PeImage::parse_any_arch(&buf, buf.len()),
            Err(Error::BufferTooSmall(Some(n))) if n == TEST_LOADED_IMAGE_SIZE as usize,
        );
    }

    #[test]
    fn test_pe_rejects_entry_point_in_non_executable_section() {
        let mut img = TestPeImage::default();
        img.opt.address_of_entry_point = TEST_DATA_RVA + 0x80;
        let buf = img.to_bytes();

        assert_matches!(PeImage::parse_any_arch(&buf, buf.len()), Err(Error::InvalidInput));
    }

    #[test]
    fn test_pe_rejects_entry_point_in_exec_bss_tail() {
        let mut img = TestPeImage::default();
        img.sections[0].size_of_raw_data = TEST_TEXT_SIZE / 2;
        img.opt.address_of_entry_point = TEST_TEXT_RVA + TEST_TEXT_SIZE / 2;
        let buf = img.to_bytes();

        assert_matches!(PeImage::parse_any_arch(&buf, buf.len()), Err(Error::InvalidInput));
    }

    #[test]
    fn test_pe_rejects_section_alignment_below_page_size() {
        let mut img = TestPeImage::default();
        img.opt.section_alignment = PE_MIN_SECTION_ALIGNMENT / 2;
        let buf = img.to_bytes();

        assert_matches!(PeImage::parse_any_arch(&buf, buf.len()), Err(Error::InvalidAlignment));
    }

    #[test]
    fn test_pe_rejects_section_alignment_non_power_of_two() {
        let mut img = TestPeImage::default();
        img.opt.section_alignment = PE_MIN_SECTION_ALIGNMENT + 0x1000;
        let buf = img.to_bytes();

        assert_matches!(PeImage::parse_any_arch(&buf, buf.len()), Err(Error::InvalidAlignment));
    }

    #[test]
    fn test_pe_rejects_unaligned_section() {
        const OFFSET: u32 = 0x200;
        let mut img = TestPeImage::default();
        img.sections[0].virtual_address += OFFSET;
        img.sections[0].pointer_to_raw_data += OFFSET;
        img.sections[0].virtual_size -= OFFSET;
        img.sections[0].size_of_raw_data -= OFFSET;
        img.opt.address_of_entry_point += OFFSET;
        let buf = img.to_bytes();

        assert_matches!(PeImage::parse_any_arch(&buf, buf.len()), Err(Error::InvalidAlignment));
    }

    #[test]
    fn test_pe_rejects_non_1_to_1_section_offset() {
        let mut img = TestPeImage::default();
        img.sections[0].pointer_to_raw_data = TEST_TEXT_RVA / 2;
        let buf = img.to_bytes();

        let res = PeImage::parse_any_arch(&buf, buf.len());

        assert_matches!(res, Err(Error::Unsupported));
    }

    #[test]
    fn test_pe_rejects_overlapping_sections() {
        let mut img = TestPeImage::default();
        img.sections[0].virtual_size = TEST_TEXT_SIZE + 0x1000;
        let buf = img.to_bytes();

        assert_matches!(PeImage::parse_any_arch(&buf, buf.len()), Err(Error::InvalidInput));
    }

    #[test]
    fn test_pe_rejects_section_end_overflow() {
        let mut img = TestPeImage::default();
        img.sections[2].virtual_size = u32::MAX;
        let buf = img.to_bytes();

        assert_matches!(PeImage::parse_any_arch(&buf, buf.len()), Err(Error::InvalidInput));
    }

    #[test]
    fn test_pe_rejects_section_past_image_size() {
        let mut img = TestPeImage::default();
        img.sections[2].virtual_size = TEST_BSS_SIZE + 1;
        let buf = img.to_bytes();

        assert_matches!(PeImage::parse_any_arch(&buf, buf.len()), Err(Error::InvalidInput));
    }

    #[test]
    fn test_pe_rejects_wx_section() {
        let mut img = TestPeImage::default();
        img.sections[0].characteristics =
            IMAGE_SCN_MEM_READ | IMAGE_SCN_MEM_WRITE | IMAGE_SCN_MEM_EXECUTE;
        let buf = img.to_bytes();

        let res = PeImage::parse_any_arch(&buf, buf.len());

        assert_matches!(res, Err(Error::InvalidInput));
    }

    #[test]
    fn test_pe_zero_bss_clears_section_bss() {
        const TEXT_TRIMMED_RAW_SIZE: u32 = TEST_TEXT_SIZE / 2;
        const TEXT_START: usize = TEST_TEXT_RVA as usize;
        const TEXT_BSS_START: usize = (TEST_TEXT_RVA + TEXT_TRIMMED_RAW_SIZE) as usize;
        const TEXT_END: usize = (TEST_TEXT_RVA + TEST_TEXT_SIZE) as usize;
        const DATA_START: usize = TEST_DATA_RVA as usize;
        const DATA_BSS_START: usize = (TEST_DATA_RVA + TEST_DATA_RAW_SIZE) as usize;
        const IMAGE_END: usize = TEST_LOADED_IMAGE_SIZE as usize;

        let mut img = TestPeImage::default();
        img.sections[0].size_of_raw_data = TEXT_TRIMMED_RAW_SIZE;
        let mut loaded = img.to_bytes();
        loaded[TEXT_START..TEXT_BSS_START].fill(0x55);
        loaded[TEXT_BSS_START..TEXT_END].fill(0xFF);
        loaded[DATA_START..DATA_BSS_START].fill(0x66);
        loaded[DATA_BSS_START..IMAGE_END].fill(0xAA);

        let mut pe = PeImage::parse_any_arch(&mut loaded, DATA_BSS_START).unwrap();
        pe.zero_bss().unwrap();

        assert_eq!(pe.attributes().image_size, TEST_LOADED_IMAGE_SIZE);
        assert!(loaded[TEXT_START..TEXT_BSS_START].iter().all(|&b| b == 0x55));
        assert!(loaded[TEXT_BSS_START..TEXT_END].iter().all(|&b| b == 0));
        assert!(loaded[DATA_START..DATA_BSS_START].iter().all(|&b| b == 0x66));
        assert!(loaded[DATA_BSS_START..IMAGE_END].iter().all(|&b| b == 0));
    }
}
