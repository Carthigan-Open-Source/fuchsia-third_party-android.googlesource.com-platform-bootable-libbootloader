# GBL EFI AVF Protocol

|                |            |
| :------------- | :--------- |
| **Status**     | Stable     |
| **Created**    | 2025-03-31 |
| **Stabilized** | 2026-05-22 |

## GBL_EFI_AVF_PROTOCOL

### Summary

While GBL is responsible for loading pvmfw and constructing the corresponding
configuration to share with the Android Virtualization Framework, it still
relies on the firmware through this protocol to get certain configurations.

The `GBL_EFI_AVF_PROTOCOL` is optional. When implemented, GBL loads pvmfw along
with related configuration, and refuses to boot if any error occurs. If the
protocol is not present, GBL ignores the `pvmfw` partition, and AVF will not be
available on such devices.

### GUID

```c
// {e7f1c4a6-0a52-4f61-bd98-9e60b559452a}
#define GBL_EFI_AVF_PROTOCOL_GUID                    \
  {                                                  \
    0xe7f1c4a6, 0x0a52, 0x4f61, {                    \
      0xbd, 0x98, 0x9e, 0x60, 0xb5, 0x59, 0x45, 0x2a \
    }                                                \
  }
```

### Revision Number

```c
#define GBL_EFI_AVF_PROTOCOL_REVISION GBL_PROTOCOL_REVISION(1, 1)
```

See [GBL Custom Protocol Revisions][custom_protocol_revisions] for details about
protocol revisions.

### Protocol Interface Structure

```c
typedef struct _GBL_EFI_AVF_PROTOCOL {
  UINT64                                   Revision;
  GBL_EFI_AVF_READ_VENDOR_DICE_HANDOVER    ReadVendorDiceHandover;
  GBL_EFI_AVF_READ_SECRETKEEPER_PUBLIC_KEY ReadSecretKeeperPublicKey;
  // Revision 1.1+.
  GBL_EFI_AVF_GET_DICE_SCHEME              GetDiceScheme;
} GBL_EFI_AVF_PROTOCOL;
```

### Parameters

#### Revision

The revision to which the `GBL_EFI_AVF_PROTOCOL` adheres. All future revisions
must be backwards compatible. If a future version is not backwards compatible, a
different GUID must be used.

#### ReadVendorDiceHandover

Retrieves the vendor DICE handover, covering GBL and earlier boot stages, to be
wrapped by GBL with pvmfw layer. See
[`ReadVendorDiceHandover()`][read_vendor_dice_handover] for more information.

#### ReadSecretKeeperPublicKey

Retrieves the Secret Keeper public key to be used in the VM reference DT built
by the GBL. See [`ReadSecretKeeperPublicKey()`][read_secret_keeper_public_key]
for more information.

#### GetDiceScheme

Reports the DICE derivation scheme GBL uses when extending the vendor DICE
handover. Added in revision 1.1. See [`GetDiceScheme()`][get_dice_scheme] for
more information.

## GBL_EFI_AVF_PROTOCOL.ReadVendorDiceHandover()

### Summary

Retrieves the vendor DICE handover, covering GBL and earlier boot stages, to be
wrapped by GBL with pvmfw layer.

### Prototype

```c
typedef
EFI_STATUS
(EFIAPI *GBL_EFI_AVF_READ_VENDOR_DICE_HANDOVER)(
  IN GBL_EFI_AVF_PROTOCOL *Self,
  IN OUT UINTN            *HandoverSize,
  OUT UINT8               *Handover
  );
```

### Parameters

#### Self

A pointer to the `GBL_EFI_AVF_PROTOCOL` instance.

#### HandoverSize

On function call, this points to the handover buffer size provided by
`Handover`. The implementation is free to provide vendor handover up to this
size.

GBL invokes `ReadVendorDiceHandover` at most once per GBL execution and does not
retry on `EFI_BUFFER_TOO_SMALL`, so firmware does not need to cache the handover
across calls and may return an error (such as `EFI_ACCESS_DENIED`) if called
more than once. If the buffer is not large enough to fit the handover, the
function should update `HandoverSize` with the required size and return
`EFI_BUFFER_TOO_SMALL`, and GBL will refuse to boot.

`HandoverSize` must be also updated on success to let GBL determine the provided
handover size.

#### Handover

Pointer to a pre-allocated buffer to store vendor DICE handover provided by FW.

### Description

The Android Virtualization Framework (AVF) leverages the DICE chain (see [Open
Profile for DICE][opendice]) to allow protected VMs (pVMs) to securely prove
their identity to both local and remote entities.

GBL constructs the resulting DICE chain handover by wrapping the vendor DICE
chain, obtained from the firmware via this UEFI call, with the `pvmfw` layer. To
ensure compliance with AVF security requirements, the provided vendor DICE
handover must meet the following criteria:

1. Must provide CDIs and Android DICE chain describing the previous boot steps
   following the [`AndroidDiceHandover`][dice_handover] format defined by the
   [Open Profile for DICE][opendice] reference implementation.
2. Must be rooted in the hardware-backed Unique Device Secret (UDS) on devices
   that fully implement DICE.
3. The FRS (factory reset secret), stored in tamper-evident storage and changed
   during every factory reset, must be used as a hidden input for one of the
   certificates describing a boot stage covered by the vendor DICE chain.
4. GBL must be the latest boot stage described in the vendor DICE chain. GBL EFI
   app code segment should be used as the "code input", and the signatures
   segment as the "authority input" for CDIs calculation.

The resulting DICE chain handover built by GBL is exposed to AVF through the
`/reserved-memory` HLOS device tree node `pkvm_guest_firmware`, marked as
`compatible="linux,pkvm-guest-firmware-memory"`, following the
[pvmfw][pvmfw_firmware_memory] specification.

GBL relies on the presence of this protocol to determine whether AVF is
supported or not. If present, GBL will run AVF-related setup (loading pVM
firmware and generating configuration data). In addition, GBL will add the
corresponding bootconfig parameters used by AVF -
`androidboot.hypervisor.protected_vm.supported`, and
`androidboot.hypervisor.vm.supported`.

The AVF protocol can be uninstalled at runtime if needed. In that case, GBL will
skip all the AVF-related work. To uninstall AVF protocol, use the
`UninstallProtocolInterface` function.

TODO(b/578052649): be less specific about AVF DICE requirements once protocol is
mainly adopted by the ecosystem.

### Status Codes Returned

| Return Code            | Semantics                                                                                                 |
| :--------------------- | :-------------------------------------------------------------------------------------------------------- |
| `EFI_SUCCESS`          | Handover was successfully written.                                                                        |
| `EFI_BUFFER_TOO_SMALL` | The buffer is too small; `HandoverSize` has been updated with the required size; GBL will refuse to boot. |
| Other                  | Error loading vendor DICE handover (including subsequent calls); GBL will refuse to boot.                 |

## GBL_EFI_AVF_PROTOCOL.ReadSecretKeeperPublicKey()

### Summary

Retrieves the Secret Keeper public key to be used in the VM reference DT built
by GBL.

### Prototype

```c
typedef
EFI_STATUS
(EFIAPI *GBL_EFI_AVF_READ_SECRET_KEEPER_PUBLIC_KEY)(
  IN GBL_EFI_AVF_PROTOCOL *Self,
  IN OUT UINTN            *PublicKeySize,
  OUT UINT8               *PublicKey
  );
```

### Parameters

#### Self

A pointer to the `GBL_EFI_AVF_PROTOCOL` instance.

#### PublicKeySize

On function call, this points to the Secret Keeper public key buffer size
provided by `PublicKey`. The implementation is free to provide public key up to
this size.

If the buffer is not large enough to fit the public key, the function should
update `PublicKeySize` with the required size and return `EFI_BUFFER_TOO_SMALL`;
GBL will then allocate a larger buffer and repeat the
`ReadSecretKeeperPublicKey` call.

`PublicKeySize` must be also updated on success to let GBL determine the
provided public key size.

#### PublicKey

Pointer to a pre-allocated buffer to store Secret Keeper public key provided by
FW.

### Description

The Android Virtualization Framework (AVF) relies on reference DT provided as a
third entry of the PVMFW configuration to enable an additional verification of
the pVMs.

GBL is responsible for constructing the reference DT configuration following the
[pvmfw requirements][pvmfw_reference_dt] for Android bootloader. This UEFI
method is used by GBL to obtain the Secret Keeper public key from the FW.

### Status Codes Returned

| Return Code            | Semantics                                                                         |
| :--------------------- | :-------------------------------------------------------------------------------- |
| `EFI_SUCCESS`          | Secret Keeper public key was successfully written.                                |
| `EFI_BUFFER_TOO_SMALL` | The buffer is too small; `PublicKeySize` has been updated with the required size. |
| Other                  | Error loading Secret Keeper public key; GBL will refuse to boot                   |

## GBL_EFI_AVF_PROTOCOL.GetDiceScheme()

### Summary

Reports the DICE derivation scheme GBL uses when extending the vendor DICE
handover. Added in revision 1.1.

### Prototype

```c
typedef
EFI_STATUS
(EFIAPI *GBL_EFI_AVF_GET_DICE_SCHEME)(
  IN GBL_EFI_AVF_PROTOCOL     *Self,
  OUT GBL_EFI_AVF_DICE_SCHEME *Scheme
  );
```

### Related Definitions

```c
enum {
  GBL_EFI_AVF_DICE_SCHEME_INVALID = 0,
  GBL_EFI_AVF_DICE_SCHEME_V1 = 1,
  GBL_EFI_AVF_DICE_SCHEME_COMPAT_SPLIT_ROOT_VBMETA = 0x10001,
  GBL_EFI_AVF_DICE_SCHEME_COMPAT_SPLIT_ROOT_VBMETA_PQ_DICE = 0x10002,
};
typedef UINT32 GBL_EFI_AVF_DICE_SCHEME;
```

Main-line schemes (`V1`, `V2`, ...) count up from 1 and compatibility schemes
(`COMPAT_*`) count up from `0x10001`, so the two never collide.

- `GBL_EFI_AVF_DICE_SCHEME_INVALID`: Invalid scheme value; never valid. GBL
  initializes `*Scheme` with this value before calling `GetDiceScheme()` so
  firmware that returns `EFI_SUCCESS` without writing `*Scheme` is caught.
- `GBL_EFI_AVF_DICE_SCHEME_V1`: Initial main-line scheme, implied by protocol
  revision 1.0. Derives one `pvmfw` layer on top of the vendor handover:
  - Code hash: SHA-512 vbmeta digest.
  - Authority hash: SHA-512 over the public keys of all vbmeta images (all
    zeros when unlocked and none is available).
  - Mode: Normal, Maintenance in recovery, Debug when unlocked.
  - Config descriptor: `component_name` `"pvmfw"`, `resettable`,
    `security_version` equal to the vbmeta rollback index, and RKP VM marker.
  - Hidden input: all zeros.
- `GBL_EFI_AVF_DICE_SCHEME_COMPAT_SPLIT_ROOT_VBMETA`: Compatibility scheme for
  devices migrating from legacy ABL only. It binds less than V1 (no rollback
  index, only the root vbmeta key), so new devices must use a main-line scheme.
  Derives two layers on top of the vendor handover (with all-zero hidden
  inputs):
  - `AVB` layer: SHA-512 vbmeta digest as code hash; SHA-512 of the root
    vbmeta public key as authority hash on a verified (Green/Yellow) boot, or
    all zeros otherwise; mode Normal, Maintenance in recovery, or Debug when
    unverified; `component_version` packed from boot header `os_version` or
    the `system` vbmeta `os_version`/`security_patch` properties; RKP VM
    marker.
  - `Protected VM firmware` layer: all-zero code and authority hashes, Normal
    mode, RKP VM marker.
- `GBL_EFI_AVF_DICE_SCHEME_COMPAT_SPLIT_ROOT_VBMETA_PQ_DICE`: Like
  `COMPAT_SPLIT_ROOT_VBMETA`, except both layers' configuration descriptors
  carry `security_version = 0`, matching legacy bootloaders built with
  post-quantum DICE support.

### Parameters

- `Self`: A pointer to the `GBL_EFI_AVF_PROTOCOL` instance.
- `Scheme`: Output pointer updated with the device's `GBL_EFI_AVF_DICE_SCHEME`.

### Description

A device's DICE derivation scheme must never change, because pVM secrets depend
on it. If `GetDiceScheme()` fails or reports an unsupported scheme, GBL refuses
to boot.

### Status Codes Returned

| Return Code             | Semantics                                                    |
| :---------------------- | :----------------------------------------------------------- |
| `EFI_SUCCESS`           | `Scheme` was updated with a valid `GBL_EFI_AVF_DICE_SCHEME`. |
| `EFI_INVALID_PARAMETER` | `Self` or `Scheme` is `NULL`.                                |
| Other                   | Error reading the scheme; GBL refuses to boot.               |

[read_vendor_dice_handover]: #gbl_efi_avf_protocol_readvendordicehandover
[get_dice_scheme]: #gbl_efi_avf_protocol_getdicescheme
[read_secret_keeper_public_key]: #gbl_efi_avf_protocol_readsecretkeeperpublickey
[custom_protocol_revisions]: efi_integration.md#gbl-custom-protocol-revisions
[dice_handover]:
  https://pigweed.googlesource.com/open-dice/+/42ae7760023/src/android.c#212
[opendice]:
  https://pigweed.googlesource.com/open-dice/+/refs/heads/main/docs/specification.md
[pvmfw_firmware_memory]:
  https://cs.android.com/android/platform/superproject/main/+/cf9c0b1007e87a58cb18a72d59ab488b72016c74:packages/modules/Virtualization/guest/pvmfw/README.md;l=71
[pvmfw_reference_dt]:
  https://cs.android.com/android/platform/superproject/main/+/cf9c0b1007e87a58cb18a72d59ab488b72016c74:packages/modules/Virtualization/guest/pvmfw/README.md;l=227
