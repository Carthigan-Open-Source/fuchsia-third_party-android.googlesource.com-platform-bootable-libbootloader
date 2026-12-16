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

//! Linux x86 boot protocol ("zero page") ABI data structures and helpers.
//!
//! These Rust types implement the binary ABI contract defined by the Linux x86
//! boot protocol specification (`Documentation/arch/x86/boot.rst` and
//! `Documentation/arch/x86/zero-page.rst`), analogous to
//! `gbl/libboot/src/kernel.rs` for ARM64 and RISC-V Linux image headers.
//! Implementing the wire layout directly in Rust avoids depending on the host
//! Linux musl sysroot (`@linux_x86_64_sysroot`) from bare-metal UEFI builds.
//!
//! Compile-time assertions verify every struct size, alignment, and field
//! offset in all builds.

use core::mem::{align_of, offset_of, size_of};
use liberror::{Error, Result};
use zerocopy::{FromBytes, FromZeros, Immutable, IntoBytes, KnownLayout, Ref, Unaligned};

/// Maximum number of inline E820 entries in the x86 zero page.
pub const E820_MAX_ENTRIES_ZEROPAGE: usize = 128;

/// Fixed 512-byte sector unit used by the x86 boot protocol.
const SECTOR_SIZE: usize = 512;

/// `loadflags` bit indicating the protected-mode kernel loads at `0x10_0000`.
const LOAD_FLAG_LOADED_HIGH: u8 = 0x1;

/// Single E820 physical memory map descriptor (20 bytes, packed).
#[repr(C, packed)]
#[derive(
    Debug,
    Default,
    Copy,
    Clone,
    PartialEq,
    Eq,
    Immutable,
    IntoBytes,
    FromBytes,
    KnownLayout,
    Unaligned,
)]
pub struct E820Entry {
    /// Region base physical address.
    pub addr: u64,
    /// Region length in bytes.
    pub size: u64,
    /// E820 region type identifier.
    pub r#type: u32,
}

/// UEFI handoff descriptor placed at zero-page offset `0x1c0`.
#[repr(C)]
#[derive(
    Debug, Default, Copy, Clone, PartialEq, Eq, Immutable, IntoBytes, FromBytes, KnownLayout,
)]
pub struct EfiInfo {
    /// Four-byte loader tag (`"EL64"` or `"EL32"`).
    pub efi_loader_signature: u32,
    /// Low 32 bits of the UEFI system table physical address.
    pub efi_systab: u32,
    /// Stride in bytes of each UEFI memory descriptor.
    pub efi_memdesc_size: u32,
    /// Revision of the UEFI memory descriptor format.
    pub efi_memdesc_version: u32,
    /// Low 32 bits of the UEFI memory map physical address.
    pub efi_memmap: u32,
    /// Total byte size of the UEFI memory map buffer.
    pub efi_memmap_size: u32,
    /// High 32 bits of the UEFI system table physical address.
    pub efi_systab_hi: u32,
    /// High 32 bits of the UEFI memory map physical address.
    pub efi_memmap_hi: u32,
}

/// x86 bzImage setup header located at zero-page offset `0x1f1`.
///
/// Field names follow the Linux x86 boot protocol table in
/// `Documentation/arch/x86/boot.rst`.
#[repr(C, packed)]
#[derive(
    Debug,
    Default,
    Copy,
    Clone,
    PartialEq,
    Eq,
    Immutable,
    IntoBytes,
    FromBytes,
    KnownLayout,
    Unaligned,
)]
pub struct SetupHeader {
    /// Setup sector count (512-byte sectors; `0` implies `4`).
    pub setup_sects: u8,
    /// Read-only root mount flag.
    pub root_flags: u16,
    /// Protected-mode image size in 16-byte units.
    pub syssize: u32,
    /// Legacy unused field.
    pub ram_size: u16,
    /// Video mode selector.
    pub vid_mode: u16,
    /// Default root device ID.
    pub root_dev: u16,
    /// Boot sector signature (`0xAA55`).
    pub boot_flag: u16,
    /// x86 real-mode jump instruction.
    pub jump: u16,
    /// Four-byte ASCII header magic (`"HdrS"`).
    pub header: u32,
    /// Protocol version, encoded as `(major << 8) | minor`.
    pub version: u16,
    /// Real-mode switch callback hook.
    pub realmode_swtch: u32,
    /// Legacy load-low segment address.
    pub start_sys_seg: u16,
    /// Setup-relative offset to the kernel version string.
    pub kernel_version: u16,
    /// Bootloader type/version byte (`0xff` for custom loaders).
    pub type_of_loader: u8,
    /// Boot option bitmask.
    pub loadflags: u8,
    /// High-load relocation byte count.
    pub setup_move_size: u16,
    /// 32-bit protected-mode entry address.
    pub code32_start: u32,
    /// Low 32 bits of the initrd physical address.
    pub ramdisk_image: u32,
    /// Low 32 bits of the initrd byte size.
    pub ramdisk_size: u32,
    /// Legacy unused field.
    pub bootsect_kludge: u32,
    /// Setup-relative heap end offset minus `0x200`.
    pub heap_end_ptr: u16,
    /// Full-byte extension for the version nibble of `type_of_loader`.
    pub ext_loader_ver: u8,
    /// Full-byte extension for the type nibble of `type_of_loader`.
    pub ext_loader_type: u8,
    /// Low 32 bits of the kernel command-line physical address.
    pub cmd_line_ptr: u32,
    /// Highest valid physical address for the initrd.
    pub initrd_addr_max: u32,
    /// Byte alignment required for a relocatable kernel.
    pub kernel_alignment: u32,
    /// Non-zero when the kernel supports relocation.
    pub relocatable_kernel: u8,
    /// Log2 of the minimum kernel alignment.
    pub min_alignment: u8,
    /// Extended loader capability bitmask.
    pub xloadflags: u16,
    /// Maximum supported command-line byte length (read-only).
    pub cmdline_size: u32,
    /// Hardware subarchitecture identifier.
    pub hardware_subarch: u32,
    /// Subarchitecture-specific data field.
    pub hardware_subarch_data: u64,
    /// Offset of the compressed kernel payload.
    pub payload_offset: u32,
    /// Byte length of the compressed kernel payload.
    pub payload_length: u32,
    /// Physical address of the linked setup-data list head.
    pub setup_data: u64,
    /// Preferred kernel physical load address.
    pub pref_address: u64,
    /// Total early-boot memory span required by the kernel.
    pub init_size: u32,
    /// Offset to the EFI handover entry point.
    pub handover_offset: u32,
    /// Image-start-relative offset to the kernel info block.
    pub kernel_info_offset: u32,
}

/// 4096-byte Linux x86 "zero page" boot parameters page.
///
/// Unused legacy sub-structures (video, APM, IST, EDID, EDD) are represented as
/// opaque offset-named reserved byte arrays while keeping loader-relevant
/// fields accessible at their specification offsets.
#[repr(C, packed)]
#[derive(Copy, Clone, Immutable, IntoBytes, FromBytes, KnownLayout, Unaligned)]
pub struct BootParams {
    // Legacy screen, APM, tboot, and IST blocks.
    _reserved_0x000_0x070: [u8; 0x70],
    /// ACPI RSDP physical address.
    pub acpi_rsdp_addr: u64,
    // Legacy disk, sys_desc_table, and OLPC header blocks.
    _reserved_0x078_0x0c0: [u8; 0x48],
    /// High 32 bits of the initrd physical address.
    pub ext_ramdisk_image: u32,
    /// High 32 bits of the initrd byte size.
    pub ext_ramdisk_size: u32,
    /// High 32 bits of the command-line physical address.
    pub ext_cmd_line_ptr: u32,
    // Reserved padding.
    _reserved_0x0cc_0x13c: [u8; 0x70],
    /// Confidential-computing blob physical address.
    pub cc_blob_address: u32,
    // EDID block.
    _reserved_0x140_0x1c0: [u8; 0x80],
    /// UEFI handoff descriptor.
    pub efi_info: EfiInfo,
    // Legacy alt_mem_k and scratch fields.
    _reserved_0x1e0_0x1e8: [u8; 0x8],
    /// Count of populated entries in `e820_table`.
    pub e820_entries: u8,
    // Legacy EDD counts and keyboard status.
    _reserved_0x1e9_0x1ec: [u8; 0x3],
    /// UEFI Secure Boot status byte.
    pub secure_boot: u8,
    // Reserved padding.
    _reserved_0x1ed_0x1ef: [u8; 0x2],
    /// Zero-page clean-initialization sentinel.
    pub sentinel: u8,
    // Reserved padding.
    _reserved_0x1f0_0x1f1: [u8; 0x1],
    /// bzImage setup header.
    pub hdr: SetupHeader,
    // Reserved padding and EDD MBR signatures.
    _reserved_0x26c_0x2d0: [u8; 0x2d0 - 0x1f1 - size_of::<SetupHeader>()],
    /// Inline E820 physical memory map.
    pub e820_table: [E820Entry; E820_MAX_ENTRIES_ZEROPAGE],
    // EDD table and trailing padding.
    _reserved_0xcd0_0x1000: [u8; 0x1000 - 0xcd0],
}

impl Default for BootParams {
    fn default() -> Self {
        Self::new_zeroed()
    }
}

impl BootParams {
    /// Casts a byte prefix into a shared `BootParams` reference.
    pub fn from_bytes_ref(buffer: &[u8]) -> Result<&BootParams> {
        Ok(Ref::into_ref(
            Ref::<_, BootParams>::new_from_prefix(buffer)
                .ok_or(Error::BufferTooSmall(Some(size_of::<BootParams>())))?
                .0,
        ))
    }

    /// Casts a mutable byte prefix into a mutable `BootParams` reference.
    pub fn from_bytes_mut(buffer: &mut [u8]) -> Result<&mut BootParams> {
        Ok(Ref::into_mut(
            Ref::<_, BootParams>::new_from_prefix(buffer)
                .ok_or(Error::BufferTooSmall(Some(size_of::<BootParams>())))?
                .0,
        ))
    }

    /// Checks whether the bzImage header magic and boot protocol version are supported.
    pub fn check(&self) -> Result<()> {
        if !(self.hdr.boot_flag == 0xAA55 && self.hdr.header.to_le_bytes() == *b"HdrS") {
            return Err(Error::BadMagic);
        }

        if !(self.hdr.version >= 0x0206 && ((self.hdr.loadflags & LOAD_FLAG_LOADED_HIGH) != 0)) {
            return Err(Error::UnsupportedVersion);
        }

        Ok(())
    }

    /// Returns the number of 512-byte sectors in the setup code section.
    pub fn setup_sects(&self) -> usize {
        match self.hdr.setup_sects {
            0 => 4,
            v => v as usize,
        }
    }

    /// Returns the byte offset of the protected-mode kernel in the bzImage.
    ///
    /// Equal to one legacy boot sector plus the setup code section.
    pub fn kernel_off(&self) -> usize {
        (1 + self.setup_sects()) * SECTOR_SIZE
    }
}

macro_rules! assert_const_offsets {
    ($ty:ty, $($field:ident = $off:literal),+ $(,)?) => {
        $(
            const _: () = assert!(
                offset_of!($ty, $field) == $off,
                concat!("unexpected offset for ", stringify!($ty), "::", stringify!($field)),
            );
        )+
    };
}

macro_rules! assert_setup_header_abs_offsets {
    ($($field:ident = $off:literal),+ $(,)?) => {
        $(
            const _: () = assert!(
                offset_of!(BootParams, hdr) + offset_of!(SetupHeader, $field) == $off,
                concat!("unexpected zeropage offset for SetupHeader::", stringify!($field)),
            );
        )+
    };
}

const _: () = {
    assert!(size_of::<E820Entry>() == 20, "E820Entry must be 20 bytes");
    assert!(align_of::<E820Entry>() == 1, "E820Entry must have 1-byte alignment");
    assert!(size_of::<EfiInfo>() == 32, "EfiInfo must be 32 bytes");
    assert!(align_of::<EfiInfo>() == 4, "EfiInfo must have 4-byte alignment");
    assert!(size_of::<SetupHeader>() == 123, "SetupHeader must be 123 bytes");
    assert!(align_of::<SetupHeader>() == 1, "SetupHeader must have 1-byte alignment");
    assert!(size_of::<BootParams>() == 4096, "BootParams must be 4096 bytes");
    assert!(align_of::<BootParams>() == 1, "BootParams must have 1-byte alignment");
};

assert_const_offsets!(E820Entry, addr = 0x00, size = 0x08, r#type = 0x10);

assert_const_offsets!(
    EfiInfo,
    efi_loader_signature = 0x00,
    efi_systab = 0x04,
    efi_memdesc_size = 0x08,
    efi_memdesc_version = 0x0c,
    efi_memmap = 0x10,
    efi_memmap_size = 0x14,
    efi_systab_hi = 0x18,
    efi_memmap_hi = 0x1c,
);

assert_setup_header_abs_offsets!(
    setup_sects = 0x1f1,
    root_flags = 0x1f2,
    syssize = 0x1f4,
    ram_size = 0x1f8,
    vid_mode = 0x1fa,
    root_dev = 0x1fc,
    boot_flag = 0x1fe,
    jump = 0x200,
    header = 0x202,
    version = 0x206,
    realmode_swtch = 0x208,
    start_sys_seg = 0x20c,
    kernel_version = 0x20e,
    type_of_loader = 0x210,
    loadflags = 0x211,
    setup_move_size = 0x212,
    code32_start = 0x214,
    ramdisk_image = 0x218,
    ramdisk_size = 0x21c,
    bootsect_kludge = 0x220,
    heap_end_ptr = 0x224,
    ext_loader_ver = 0x226,
    ext_loader_type = 0x227,
    cmd_line_ptr = 0x228,
    initrd_addr_max = 0x22c,
    kernel_alignment = 0x230,
    relocatable_kernel = 0x234,
    min_alignment = 0x235,
    xloadflags = 0x236,
    cmdline_size = 0x238,
    hardware_subarch = 0x23c,
    hardware_subarch_data = 0x240,
    payload_offset = 0x248,
    payload_length = 0x24c,
    setup_data = 0x250,
    pref_address = 0x258,
    init_size = 0x260,
    handover_offset = 0x264,
    kernel_info_offset = 0x268,
);

assert_const_offsets!(
    BootParams,
    acpi_rsdp_addr = 0x070,
    ext_ramdisk_image = 0x0c0,
    ext_ramdisk_size = 0x0c4,
    ext_cmd_line_ptr = 0x0c8,
    cc_blob_address = 0x13c,
    efi_info = 0x1c0,
    e820_entries = 0x1e8,
    secure_boot = 0x1ec,
    sentinel = 0x1ef,
    hdr = 0x1f1,
    e820_table = 0x2d0,
);

#[cfg(test)]
mod tests {
    use super::*;

    /// Builds a minimal valid bzImage zero page using raw protocol byte offsets
    /// (independent of `BootParams` field layout) so parser tests verify the ABI.
    fn valid_bzimage_buffer() -> [u8; size_of::<BootParams>()] {
        let mut buf = [0u8; size_of::<BootParams>()];
        buf[0x1fe..0x200].copy_from_slice(&0xAA55u16.to_le_bytes()); // boot_flag
        buf[0x202..0x206].copy_from_slice(b"HdrS"); // header
        buf[0x206..0x208].copy_from_slice(&0x0206u16.to_le_bytes()); // version
        buf[0x211] = LOAD_FLAG_LOADED_HIGH; // loadflags
        buf
    }

    #[test]
    fn test_boot_params_default_is_zeroed() {
        let bp = BootParams::default();
        assert!(
            bp.as_bytes().iter().all(|&b| b == 0),
            "BootParams::default() must be zero-initialized"
        );
    }

    #[test]
    fn test_boot_params_short_buffer_rejected() {
        let mut short = [0u8; size_of::<BootParams>() - 1];
        assert_eq!(
            BootParams::from_bytes_ref(&short).err(),
            Some(Error::BufferTooSmall(Some(size_of::<BootParams>()))),
            "short immutable slice must fail with BufferTooSmall"
        );
        assert_eq!(
            BootParams::from_bytes_mut(&mut short).err(),
            Some(Error::BufferTooSmall(Some(size_of::<BootParams>()))),
            "short mutable slice must fail with BufferTooSmall"
        );
    }

    #[test]
    fn test_boot_params_check_validation() {
        let valid = valid_bzimage_buffer();
        let bp = BootParams::from_bytes_ref(&valid).expect("valid buffer parses");
        assert!(bp.check().is_ok(), "valid bzImage header must pass check()");

        let mut bad_flag = valid;
        BootParams::from_bytes_mut(&mut bad_flag).unwrap().hdr.boot_flag = 0;
        assert_eq!(
            BootParams::from_bytes_ref(&bad_flag).unwrap().check(),
            Err(Error::BadMagic),
            "missing 0xAA55 boot_flag must fail with BadMagic"
        );

        let mut bad_magic = valid;
        BootParams::from_bytes_mut(&mut bad_magic).unwrap().hdr.header = 0;
        assert_eq!(
            BootParams::from_bytes_ref(&bad_magic).unwrap().check(),
            Err(Error::BadMagic),
            "missing HdrS signature must fail with BadMagic"
        );

        let mut old_ver = valid;
        BootParams::from_bytes_mut(&mut old_ver).unwrap().hdr.version = 0x0205;
        assert_eq!(
            BootParams::from_bytes_ref(&old_ver).unwrap().check(),
            Err(Error::UnsupportedVersion),
            "boot protocol < 2.06 must fail with UnsupportedVersion"
        );

        let mut low_load = valid;
        BootParams::from_bytes_mut(&mut low_load).unwrap().hdr.loadflags = 0;
        assert_eq!(
            BootParams::from_bytes_ref(&low_load).unwrap().check(),
            Err(Error::UnsupportedVersion),
            "missing LOADED_HIGH flag must fail with UnsupportedVersion"
        );
    }

    #[test]
    fn test_boot_params_setup_sects_and_kernel_off() {
        let mut buf = valid_bzimage_buffer();
        buf[0x1f1] = 0; // setup_sects
        let bp = BootParams::from_bytes_ref(&buf).unwrap();
        assert_eq!(bp.setup_sects(), 4, "setup_sects == 0 must default to 4");
        assert_eq!(bp.kernel_off(), 5 * SECTOR_SIZE, "kernel_off must include boot sector");

        buf[0x1f1] = 7; // setup_sects
        let bp = BootParams::from_bytes_ref(&buf).unwrap();
        assert_eq!(bp.setup_sects(), 7, "explicit setup_sects value must be preserved");
        assert_eq!(bp.kernel_off(), 8 * SECTOR_SIZE, "kernel_off for 7 setup sectors");
    }
}
