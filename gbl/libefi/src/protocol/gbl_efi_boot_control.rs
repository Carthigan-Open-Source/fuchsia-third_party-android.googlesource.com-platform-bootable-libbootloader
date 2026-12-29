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

//! Rust wrapper for `GBL_EFI_BOOT_CONTROL_PROTOCOL`.
extern crate libgbl;

use crate::efi_call;
use crate::{
    protocol::{Protocol, ProtocolInfo},
    versioned_protocol,
};
use efi_types::{
    EfiGuid, GblEfiBootControlProtocol, GblEfiLoadedOs, GblEfiOneShotBootMode, GblEfiSlotInfo,
    GblEfiUnbootableReason, Identified, GBL_EFI_BOOT_CONTROL_PROTOCOL_REVISION,
    GBL_EFI_ONE_SHOT_BOOT_MODE_NONE, GBL_EFI_UNBOOTABLE_REASON_NO_MORE_TRIES as NO_MORE_TRIES,
    GBL_EFI_UNBOOTABLE_REASON_SYSTEM_UPDATE as SYSTEM_UPDATE,
    GBL_EFI_UNBOOTABLE_REASON_USER_REQUESTED as USER_REQUESTED,
    GBL_EFI_UNBOOTABLE_REASON_VERIFICATION_FAILURE as VERIFICATION_FAILURE,
};
use liberror::{Error, Result};

use libgbl::{
    ops::LoadedOsAction,
    slots::{Bootability, Slot, Suffix, UnbootableReason},
};

/// Wraps `GBL_EFI_BOOT_CONTROL_PROTOCOL`.
pub struct GblBootControlProtocol;

versioned_protocol!(GblBootControlProtocol, GBL_EFI_BOOT_CONTROL_PROTOCOL_REVISION);

/// The first protocol revision where `handle_loaded_os()` returning `EFI_ABORTED` requests a
/// post-load fastboot pause.
const HANDLE_LOADED_OS_PAUSE_REVISION: Revision = Revision { major: 1, minor: 1 };

impl ProtocolInfo for GblBootControlProtocol {
    type InterfaceType = GblEfiBootControlProtocol;

    const GUID: EfiGuid = GblEfiBootControlProtocol::GUID;

    const METRICS_TAG: Option<&'static str> = Some("gbl_boot_control");
}

fn from_efi_unbootable_reason(reason: GblEfiUnbootableReason) -> UnbootableReason {
    match reason {
        NO_MORE_TRIES => UnbootableReason::NoMoreTries,
        SYSTEM_UPDATE => UnbootableReason::SystemUpdate,
        USER_REQUESTED => UnbootableReason::UserRequested,
        VERIFICATION_FAILURE => UnbootableReason::VerificationFailure,
        _ => UnbootableReason::Unknown,
    }
}

/// Newtype around GblEfiSlotInfo to bypass orphan rule.
pub struct GblSlot(pub(crate) GblEfiSlotInfo);

impl From<GblEfiSlotInfo> for GblSlot {
    fn from(slot: GblEfiSlotInfo) -> Self {
        Self(slot)
    }
}

impl TryFrom<GblSlot> for libgbl::slots::Slot {
    type Error = liberror::Error;
    fn try_from(info: GblSlot) -> Result<Self> {
        let info = info.0;
        Ok(Slot {
            suffix: Suffix::try_from(char::try_from(info.suffix)?)?,
            priority: info.priority.into(),
            bootability: match (info.successful != 0, info.remaining_tries) {
                (true, t) => Bootability::Successful(t.into()),
                (false, 0) => {
                    Bootability::Unbootable(from_efi_unbootable_reason(info.unbootable_reason as _))
                }
                (false, t) => Bootability::Retriable(t.into()),
            },
        })
    }
}

impl<'a> Protocol<'a, GblBootControlProtocol> {
    /// Wrapper of `GBL_EFI_BOOT_CONTROL_PROTOCOL.get_slot_count()`
    pub fn get_slot_count(&self) -> Result<u8> {
        let mut slot_count = 0;
        // SAFETY:
        // `self.interface_ptr()` points to a valid object established by `Protocol::new()`.
        // `self.interface_ptr()` is an input parameter and will not be retained. It outlives the call.
        // `slot_count` is an output parameter and will not be retained. It outlives the call.
        unsafe {
            efi_call!(self.interface().get_slot_count, self.interface_ptr(), &mut slot_count)?
        }
        Ok(slot_count)
    }

    /// Wrapper of `GBL_EFI_BOOT_CONTROL_PROTOCOL.get_slot_info()`
    pub fn get_slot_info(&self, idx: u8) -> Result<GblSlot> {
        let mut info: GblEfiSlotInfo = Default::default();
        // SAFETY:
        // `self.interface_ptr()` points to a valid object established by `Protocol::new()`.
        // `self.interface_ptr()` is an input parameter and will not be retained. It outlives the call.
        // `info` is an output parameter and will not be retained. It outlives the call.
        unsafe { efi_call!(self.interface().get_slot_info, self.interface_ptr(), idx, &mut info,)? }
        Ok(info.into())
    }

    /// Wrapper of `GBL_EFI_BOOT_CONTROL_PROTOCOL.get_current_slot()`
    pub fn get_current_slot(&self) -> Result<GblSlot> {
        let mut info: GblEfiSlotInfo = Default::default();
        // SAFETY:
        // `self.interface_ptr()` points to a valid object established by `Protocol::new()`.
        // `self.interface_ptr()` is an input parameter and will not be retained. It outlives the call.
        // `info` is an output parameter and will not be retained. It outlives the call.
        unsafe { efi_call!(self.interface().get_current_slot, self.interface_ptr(), &mut info)? };
        Ok(info.into())
    }

    /// Wrapper of `GBL_EFI_BOOT_CONTROL_PROTOCOL.set_active_slot()`
    pub fn set_active_slot(&self, idx: u8) -> Result<()> {
        // SAFETY:
        // `self.interface_ptr()` points to a valid object established by `Protocol::new()`.
        // `self.interface_ptr()` is an input parameter and will not be retained. It outlives the call.
        unsafe { efi_call!(self.interface().set_active_slot, self.interface_ptr(), idx) }
    }

    /// Wrapper of `GBL_EFI_BOOT_CONTROL_PROTOCOL.get_one_shot_boot_mode()`
    pub fn get_one_shot_boot_mode(&self) -> Result<GblEfiOneShotBootMode> {
        let mut mode = GBL_EFI_ONE_SHOT_BOOT_MODE_NONE;
        // SAFETY:
        // `self.interface_ptr()` points to a valid object established by `Protocol::new()`.
        // `self.interface_ptr()` is an input parameter and will not be retained. It outlives the call.
        // `mode` is an output parameter and will not be retained. It outlives the call.
        unsafe {
            efi_call!(self.interface().get_one_shot_boot_mode, self.interface_ptr(), &mut mode)?
        };
        Ok(mode)
    }

    /// Wrapper of `GBL_EFI_BOOT_CONTROL_PROTOCOL.handle_loaded_os()`.
    ///
    /// Starting in protocol revision 1.1 (`HANDLE_LOADED_OS_PAUSE_REVISION`), `EFI_ABORTED`
    /// requests pausing in post-load fastboot (enforced for unlocked devices by the caller) and
    /// maps to `Ok(LoadedOsAction::PauseInFastboot)`. Earlier protocol revisions propagate
    /// `Error::Aborted`.
    pub fn handle_loaded_os(&self, os: &GblEfiLoadedOs) -> Result<LoadedOsAction> {
        // SAFETY:
        // * `self.interface_ptr()` points to a valid `GblEfiBootControlProtocol` established by
        //   `Protocol::new()`, outlives the call, and is not retained by firmware.
        // * `os` is a valid shared reference to an initialized `GblEfiLoadedOs` that outlives
        //   the call and is neither mutated nor retained by firmware per the protocol contract.
        match unsafe { efi_call!(self.interface().handle_loaded_os, self.interface_ptr(), os) } {
            Ok(()) => Ok(LoadedOsAction::ContinueBoot),
            Err(Error::Aborted) if self.revision() >= HANDLE_LOADED_OS_PAUSE_REVISION => {
                Ok(LoadedOsAction::PauseInFastboot)
            }
            Err(e) => Err(e),
        }
    }
}

#[cfg(test)]
mod test {
    use super::*;
    use crate::test::run_test_with_mock_protocol;
    use efi_types::{
        EfiStatus, EFI_STATUS_ABORTED, EFI_STATUS_DEVICE_ERROR, EFI_STATUS_SUCCESS,
        EFI_STATUS_UNSUPPORTED,
    };

    #[test]
    fn handle_loaded_os_success() {
        /// # Safety
        ///
        /// `os` must be non-null, properly aligned, valid for reads of an initialized
        /// `GblEfiLoadedOs`, and not mutated for the duration of this call.
        unsafe extern "efiapi" fn c_success(
            _: *mut GblEfiBootControlProtocol,
            os: *const GblEfiLoadedOs,
        ) -> EfiStatus {
            // SAFETY: Guaranteed by this function's `# Safety` contract; `protocol.handle_loaded_os`
            // passes a pointer derived from the local `&GblEfiLoadedOs` reference below.
            let os = unsafe { &*os };
            assert_eq!(os.kernel, 0x1000);
            assert_eq!(os.kernel_size, 0x100);
            assert_eq!(os.ramdisk, 0x2000);
            assert_eq!(os.ramdisk_size, 0x200);
            assert_eq!(os.device_tree, 0x3000);
            assert_eq!(os.device_tree_size, 0x300);
            EFI_STATUS_SUCCESS
        }

        let c_interface = GblEfiBootControlProtocol {
            revision: GBL_EFI_BOOT_CONTROL_PROTOCOL_REVISION,
            handle_loaded_os: Some(c_success),
            ..Default::default()
        };

        run_test_with_mock_protocol(c_interface, |protocol| {
            let os = GblEfiLoadedOs {
                kernel: 0x1000,
                kernel_size: 0x100,
                ramdisk: 0x2000,
                ramdisk_size: 0x200,
                device_tree: 0x3000,
                device_tree_size: 0x300,
                reserved: Default::default(),
            };
            assert_eq!(protocol.handle_loaded_os(&os), Ok(LoadedOsAction::ContinueBoot));
        });
    }

    #[test]
    fn handle_loaded_os_aborted_revision_1_1_pauses_in_fastboot() {
        extern "efiapi" fn c_aborted(
            _: *mut GblEfiBootControlProtocol,
            _: *const GblEfiLoadedOs,
        ) -> EfiStatus {
            EFI_STATUS_ABORTED
        }

        let c_interface = GblEfiBootControlProtocol {
            revision: GBL_EFI_BOOT_CONTROL_PROTOCOL_REVISION,
            handle_loaded_os: Some(c_aborted),
            ..Default::default()
        };

        run_test_with_mock_protocol(c_interface, |protocol| {
            assert_eq!(
                protocol.handle_loaded_os(&GblEfiLoadedOs::default()),
                Ok(LoadedOsAction::PauseInFastboot),
            );
        });
    }

    #[test]
    fn handle_loaded_os_aborted_revision_1_0_propagates_error() {
        extern "efiapi" fn c_aborted(
            _: *mut GblEfiBootControlProtocol,
            _: *const GblEfiLoadedOs,
        ) -> EfiStatus {
            EFI_STATUS_ABORTED
        }

        let c_interface = GblEfiBootControlProtocol {
            revision: 0x0001_0000,
            handle_loaded_os: Some(c_aborted),
            ..Default::default()
        };

        run_test_with_mock_protocol(c_interface, |protocol| {
            assert_eq!(protocol.handle_loaded_os(&GblEfiLoadedOs::default()), Err(Error::Aborted),);
        });
    }

    #[test]
    fn handle_loaded_os_propagates_other_errors() {
        extern "efiapi" fn c_device_error(
            _: *mut GblEfiBootControlProtocol,
            _: *const GblEfiLoadedOs,
        ) -> EfiStatus {
            EFI_STATUS_DEVICE_ERROR
        }

        extern "efiapi" fn c_unsupported(
            _: *mut GblEfiBootControlProtocol,
            _: *const GblEfiLoadedOs,
        ) -> EfiStatus {
            EFI_STATUS_UNSUPPORTED
        }

        let c_device_err_iface = GblEfiBootControlProtocol {
            revision: GBL_EFI_BOOT_CONTROL_PROTOCOL_REVISION,
            handle_loaded_os: Some(c_device_error),
            ..Default::default()
        };
        run_test_with_mock_protocol(c_device_err_iface, |protocol| {
            assert_eq!(
                protocol.handle_loaded_os(&GblEfiLoadedOs::default()),
                Err(Error::DeviceError),
            );
        });

        let c_unsupported_iface = GblEfiBootControlProtocol {
            revision: GBL_EFI_BOOT_CONTROL_PROTOCOL_REVISION,
            handle_loaded_os: Some(c_unsupported),
            ..Default::default()
        };
        run_test_with_mock_protocol(c_unsupported_iface, |protocol| {
            assert_eq!(
                protocol.handle_loaded_os(&GblEfiLoadedOs::default()),
                Err(Error::Unsupported),
            );
        });
    }
}
