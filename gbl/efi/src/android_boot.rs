// Copyright 2023, The Android Open Source Project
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

use crate::{fastboot::efi_gbl_fastboot_entry, ops::Ops};
use core::convert::Infallible;
#[cfg(all(feature = "efi_boot_stub", target_arch = "aarch64"))]
use efi::DeviceHandle;
use efi::{efi_println, EfiEntry};
use libgbl::{
    android_boot::{android_main, BootBuffer, LoadedKernel},
    gbl_println, GblOps, Result,
};

/// Android bootloader main entry (before booting).
///
/// On success, returns a tuple of `(ramdisk, fdt, kernel, remains)`.
pub fn efi_android_load<'a>(
    ops: &mut Ops,
    load: BootBuffer<'a>,
) -> Result<(&'a [u8], &'a [u8], LoadedKernel<'a>, &'a mut [u8])> {
    let entry = ops.efi_entry;
    gbl_println!(ops, "Try booting as Android");
    android_main(ops, load, |fb| efi_gbl_fastboot_entry(entry, fb, false))
}

/// Boots loaded Android images.
///
/// # Safety
///
/// The caller must ensure that:
/// * `kernel` contains a valid Linux kernel image for the target architecture (e.g., verified via
///   `libavb` or explicitly accepted on an unlocked device) that is safe to execute.
/// * `ramdisk` and `fdt` contain valid initrd and flattened device tree blobs matching `kernel`.
/// * On `x86_64`, physical memory at `0x9_0000` (boot parameters and command line) and
///   `0x10_0000` (protected-mode kernel relocation target) is valid, available RAM large enough
///   for `kernel.raw()`.
#[cfg_attr(feature = "efi_boot_stub", allow(unused_variables))]
pub unsafe fn efi_android_boot(
    entry: EfiEntry,
    kernel: LoadedKernel<'static>,
    ramdisk: &'static [u8],
    fdt: &'static [u8],
    remains: &'static mut [u8],
) -> Result<Infallible> {
    efi_println!(entry, "");
    efi_println!(
        entry,
        "Booting kernel @ {:#x}, ramdisk @ {:#x}, fdt @ {:#x}",
        kernel.as_ptr() as usize,
        ramdisk.as_ptr() as usize,
        fdt.as_ptr() as usize
    );

    #[cfg(all(target_arch = "aarch64", feature = "gbl_tracing"))]
    {
        // TODO(b/578053117): Temporary test for tracing functionality.
        unsafe extern "C" {
            safe fn get_peak_stack() -> usize;
        }
        efi_println!(entry, "max stack used: {} bytes", get_peak_stack());
    }

    #[cfg(all(target_arch = "aarch64", not(feature = "efi_boot_stub")))]
    {
        let _ = efi::exit_boot_services(entry, remains)?;
        // Pass the full reserved region (`..reserved_size`) so `jump_linux_el2_or_lower` flushes
        // data caches by VA across trailing `.bss`/scratch pages before disabling MMU/D-cache.
        // SAFETY: By this function's `# Safety` contract, `kernel` contains a valid Linux kernel
        // image (with `kernel.reserved()` spanning the image and its reserved memory region), and
        // `ramdisk` and `fdt` are valid matching boot payloads.
        unsafe { boot::aarch64::jump_linux_el2_or_lower(kernel.reserved(), ramdisk, fdt) };
    }

    #[cfg(all(target_arch = "x86_64", not(feature = "efi_boot_stub")))]
    {
        use fdt::Fdt;
        use liberror::Error;
        use libgbl::android_boot::device_tree::PROP_BOOTARGS;
        use libutils::{const_cast, conversion::split_u64, InfallibleCast};
        use safemath::SafeNum;

        const EFI_PAGE_SIZE: u64 = const_cast!(efi_types::EFI_PAGE_SIZE);

        let fdt = Fdt::new(fdt)?;
        let systab_addr = entry.system_table().as_ptr() as usize;

        // Back the EFI memory map handed to Linux with firmware-reserved memory.
        //
        // `remains` is bootloader-owned reclaimable RAM. It appears in the map as EfiLoaderData
        // and is therefore reported to Linux as usable E820, so the kernel reuses it for early
        // allocations before efi_init() parses the map. The map is corrupted by the time it is
        // read, and the fault lands before any console is registered. Pages typed
        // EfiACPIReclaimMemory map to E820 ACPI, which neither the kernel nor its decompressor
        // allocates from, so the map survives until it is consumed. The Linux EFI stub uses
        // the same type. Allocate before the final
        // GetMemoryMap() so the map it returns already describes this buffer as reserved.
        // Query the required capacity instead of sizing from a possibly compacted map.
        // Allocating the buffer changes the map, so add one page of headroom.
        let _ = remains;

        let mmap_buffer = {
            const MMAP_HEADROOM_PAGES: u64 = 1;
            let bs = entry.system_table().boot_services();
            let required = SafeNum::from(bs.memory_map_size()?);
            let pages = (required + (EFI_PAGE_SIZE - 1)) / EFI_PAGE_SIZE + MMAP_HEADROOM_PAGES;
            let mmap_pages = usize::try_from(pages).map_err(Error::ArithmeticOverflow)?;
            let len = usize::try_from(pages * EFI_PAGE_SIZE).map_err(Error::ArithmeticOverflow)?;
            if isize::try_from(len).is_err() {
                return Err(Error::InvalidInput.into());
            }

            let ptr = bs.allocate_pages(
                efi_types::EFI_MEMORY_TYPE_ACPIRECLAIM_MEMORY,
                efi::AllocationAddress::Any,
                mmap_pages,
            )? as *mut u8;
            // A conforming AllocatePages() cannot return null on success, but nothing in the
            // type system says so and a null slice would be undefined behavior.
            if ptr.is_null() {
                return Err(Error::InvalidState.into());
            }
            // SAFETY:
            // * `allocate_pages` returned `mmap_pages` contiguous pages owned by this code.
            // * `len` is those pages in bytes, computed with checked arithmetic and checked
            //   above to fit in `isize`.
            // * `write_bytes` initializes every byte before the slice is created.
            // * Nothing else aliases the allocation until the kernel consumes the map.
            unsafe {
                core::ptr::write_bytes(ptr, 0, len);
                core::slice::from_raw_parts_mut(ptr, len)
            }
        };
        let bootargs = fdt.get_property("chosen", PROP_BOOTARGS)?;
        let efi_mmap = efi::exit_boot_services(entry, mmap_buffer)?;
        // SAFETY: By this function's `# Safety` contract, `kernel.raw()` contains a valid Linux
        // bzImage, `ramdisk` is a valid matching initrd, physical memory at `low_mem_addr`
        // (`0x9_0000`) is valid, and physical memory at `0x10_0000` is valid and large enough to
        // relocate `kernel.raw()`.
        Ok(unsafe {
            boot::x86::boot_linux_bzimage(
                kernel.raw(),
                ramdisk,
                bootargs,
                |e820_entries, efi_info| {
                    // "EL64" Signature tells the kernel it's a 64-bit EFI boot
                    efi_info.efi_loader_signature = 0x34364c45;
                    // Pass the physical address of the UEFI System Table
                    (efi_info.efi_systab_hi, efi_info.efi_systab) = split_u64(systab_addr.cast());

                    // Get the memory map.
                    let mmap_ptr = efi_mmap.buffer().as_ptr() as usize;

                    // Pass the Memory Map pointers and metadata
                    efi_info.efi_memdesc_version = efi_mmap.descriptor_version();
                    efi_info.efi_memdesc_size = efi_mmap.descriptor_size().try_into()?;
                    efi_info.efi_memmap_size = efi_mmap.buffer().len().try_into()?;
                    (efi_info.efi_memmap_hi, efi_info.efi_memmap) = split_u64(mmap_ptr.cast());

                    let mut idx = 0;
                    for mem in efi_mmap.into_iter() {
                        let cur_type = crate::utils::efi_to_e820_mem_type(mem.memory_type);
                        // Coalesce adjacent memory regions of similar type.
                        // We intentionally check only against the previous entry (`idx - 1`) based on
                        // the expectation that the EFI memory map is mostly sorted. This strikes a
                        // balance between time efficiency and compaction.
                        if idx != 0
                            && (e820_entries[idx - 1].r#type == cur_type)
                            && ((e820_entries[idx - 1].addr + e820_entries[idx - 1].size)
                                == mem.physical_start)
                        {
                            e820_entries[idx - 1].size += mem.number_of_pages * 4096;
                        } else {
                            if idx >= e820_entries.len() {
                                return Err(Error::MemoryMapCallbackError(-1));
                            }

                            e820_entries[idx] = boot::x86::E820Entry {
                                addr: mem.physical_start,
                                size: mem.number_of_pages * EFI_PAGE_SIZE,
                                r#type: cur_type,
                            };
                            idx += 1;
                        }
                    }

                    // Sort the memory map entries by address as required by linux boot protocol.
                    e820_entries[0..idx].sort_unstable_by_key(|e820_entry| e820_entry.addr);

                    Ok(idx.try_into()?)
                },
                0x9_0000,
            )?
        })
    }

    #[cfg(target_arch = "riscv64")]
    {
        let boot_hart_id = entry
            .system_table()
            .boot_services()
            .find_first_and_open::<efi::protocol::riscv::RiscvBootProtocol>()?
            .get_boot_hartid()?;
        efi_println!(entry, "riscv boot_hart_id: {}", boot_hart_id);
        let _ = efi::exit_boot_services(entry, remains)?;
        // SAFETY: By this function's `# Safety` contract, `kernel.raw()` contains a valid Linux
        // kernel image and `fdt` is a valid matching device tree blob.
        unsafe { boot::riscv64::jump_linux(kernel.raw(), boot_hart_id, fdt) };
    }

    #[cfg(feature = "efi_boot_stub")]
    {
        use libgbl::android_boot::device_tree::PROP_BOOTARGS;

        /// Maximum length of kernel command line in bytes, matching Linux `COMMAND_LINE_SIZE`.
        const COMMAND_LINE_SIZE: usize = 2048;

        efi_println!(entry, "Loading kernel PE/COFF image (EFI boot stub)");

        if !is_efi_boot_stub(kernel.raw()) {
            efi_println!(entry, "Unsupported PE/COFF format");
            return Err(liberror::Error::Unsupported.into());
        }

        let bs = entry.system_table().boot_services();

        let mut loaded_image = bs.load_image(kernel.raw())?;

        // Convert FDT bootargs to UTF-16 and install into LoadOptions.
        let options: arrayvec::ArrayVec<u16, COMMAND_LINE_SIZE> =
            if let Ok(bootargs) = fdt::Fdt::new(fdt)?.get_property("chosen", PROP_BOOTARGS) {
                bootargs
                    .iter()
                    .copied()
                    .take_while(|&b| b != 0)
                    .map(|b| b as u16)
                    .chain(core::iter::once(0))
                    .take(COMMAND_LINE_SIZE)
                    .collect()
            } else {
                arrayvec::ArrayVec::new()
            };

        if !options.is_empty() {
            // SAFETY: `options` is stack-allocated and the current stack frame outlives
            // `loaded_image.start()`.
            unsafe {
                loaded_image.protocol.set_load_options(
                    options.as_ptr() as *const _,
                    (options.len() * core::mem::size_of::<u16>()) as u32,
                );
            }
        }

        #[cfg(target_arch = "aarch64")]
        let fixed_handle = {
            // SAFETY: The boot app should either succeed by never returning, or fail by triggering
            // an infinite loop or system reset, so `fdt` with 'static lifetime is never
            // deallocated during EFI execution.
            unsafe {
                bs.install_configuration_table(&efi::EFI_DTB_TABLE_GUID, fdt.as_ptr() as *mut _)?;
            }

            // Install the fixed placement protocol to disable physical KASLR (does NOT disable
            // virtual KASLR which is controlled via kaslr-seed FDT node).
            // TODO: Do we really want this? Do we want the firmware to handle KASLR or rely on the
            // kernel to relocate itself?
            bs.install_null_protocol_interface(
                Some(DeviceHandle::new(loaded_image.image_handle())),
                &efi::LINUX_EFI_LOADED_IMAGE_FIXED_GUID,
            )?
        };

        #[cfg(target_arch = "x86_64")]
        let (initrd_lf2_proto, initrd_dp_proto) = {
            use efi::protocol::{
                device_path::InitrdDevicePathProtocol,
                load_file2::{InitrdLoadFile2Protocol, LoadFile2Protocol},
            };
            use spin::{Mutex, MutexGuard};

            let initrd_load_file2 = {
                static INITRD_LOAD_FILE2: Mutex<Option<InitrdLoadFile2Protocol>> = Mutex::new(None);
                let lf2 = MutexGuard::leak(INITRD_LOAD_FILE2.lock());
                lf2.insert(InitrdLoadFile2Protocol(ramdisk))
            };
            let initrd_device_path = {
                static INITRD_DEVICE_PATH: Mutex<InitrdDevicePathProtocol> =
                    Mutex::new(InitrdDevicePathProtocol);
                MutexGuard::leak(INITRD_DEVICE_PATH.lock())
            };

            let initrd_lf2_proto =
                bs.install_protocol_from_rust::<LoadFile2Protocol, _>(None, initrd_load_file2)?;
            let initrd_dp_proto = match bs
                .install_protocol_from_rust::<InitrdDevicePathProtocol, _>(
                    Some(initrd_lf2_proto.handle()),
                    initrd_device_path,
                ) {
                Ok(proto) => proto,
                Err(e) => {
                    // SAFETY: `initrd_lf2_proto` was just installed and has no active consumers.
                    let _ = unsafe { bs.uninstall_protocol_from_rust(initrd_lf2_proto) };
                    return Err(e.into());
                }
            };

            efi_println!(entry, "Installed initrd LoadFile2 protocol and handle");
            (initrd_lf2_proto, initrd_dp_proto)
        };

        efi_println!(entry, "Starting kernel EFI boot stub");
        // SAFETY: By this function's `# Safety` contract, `kernel` is a valid Linux kernel image
        // safe to execute; if `start()` returns, this function cleans up installed protocols and
        // panics immediately.
        let res = unsafe { loaded_image.start() };
        #[cfg(target_arch = "aarch64")]
        let _ = bs.uninstall_null_protocol_interface(
            fixed_handle,
            &efi::LINUX_EFI_LOADED_IMAGE_FIXED_GUID,
        );
        #[cfg(target_arch = "x86_64")]
        {
            // SAFETY: `loaded_image.start()` returned, so no active consumer retains references to
            // `initrd_dp_proto`.
            let _ = unsafe { bs.uninstall_protocol_from_rust(initrd_dp_proto) };
            // SAFETY: `loaded_image.start()` returned, so no active consumer retains references to
            // `initrd_lf2_proto`.
            let _ = unsafe { bs.uninstall_protocol_from_rust(initrd_lf2_proto) };
        }
        panic!("Failed to start kernel boot stub or kernel boot stub returned with error: {res:?}");
    }
}

/// Returns true if the kernel is compiled as a PE/COFF EFI binary (`CONFIG_EFI_STUB=y`).
#[cfg(feature = "efi_boot_stub")]
fn is_efi_boot_stub(kernel: &[u8]) -> bool {
    use libutils::InfallibleCast;

    if !kernel.starts_with(b"MZ") {
        return false;
    }
    let Some(&pe_offset_bytes) = kernel.get(0x3c..).and_then(<[u8]>::first_chunk) else {
        return false;
    };
    let pe_offset: usize = u32::from_le_bytes(pe_offset_bytes).cast();
    kernel.get(pe_offset..).unwrap_or_default().starts_with(b"PE\0\0")
}
