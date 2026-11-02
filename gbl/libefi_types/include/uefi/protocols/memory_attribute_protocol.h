/*
 * Copyright (C) 2026 The Android Open Source Project
 *
 * Licensed under the Apache License, Version 2.0 (the "License");
 * you may not use this file except in compliance with the License.
 * You may obtain a copy of the License at
 *
 *     http://www.apache.org/licenses/LICENSE-2.0
 *
 * Unless required by applicable law or agreed to in writing, software
 * distributed under the License is distributed on an "AS IS" BASIS,
 * WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
 * See the License for the specific language governing permissions and
 * limitations under the License.
 *
 * SPDX-License-Identifier: Apache-2.0 OR BSD-2-Clause-Patent
 *
 * You may choose to use or redistribute this file under
 *  (a) the Apache License, Version 2.0, or
 *  (b) the BSD 2-Clause Patent license.
 *
 * Unless you expressly elect the BSD-2-Clause-Patent terms, the Apache-2.0
 * terms apply by default.
 */

#ifndef __MEMORY_ATTRIBUTE_PROTOCOL_H__
#define __MEMORY_ATTRIBUTE_PROTOCOL_H__

#include <uefi/gbl_protocol_utils.h>
#include <uefi/types.h>

EFI_GUID(EFI_MEMORY_ATTRIBUTE_PROTOCOL_GUID, 0xf4560cf6, 0x40ec, 0x4b4a, 0xa1,
         0x92, 0xbf, 0x1d, 0x57, 0xd0, 0xb1, 0x89);

typedef struct EfiMemoryAttributeProtocol {
  EfiStatus (*get_memory_attributes)(struct EfiMemoryAttributeProtocol* self,
                                     EfiPhysicalAddr base_address,
                                     uint64_t length,
                                     EfiMemoryAttribute* attributes);
  EfiStatus (*set_memory_attributes)(struct EfiMemoryAttributeProtocol* self,
                                     EfiPhysicalAddr base_address,
                                     uint64_t length,
                                     EfiMemoryAttribute attributes);
  EfiStatus (*clear_memory_attributes)(struct EfiMemoryAttributeProtocol* self,
                                       EfiPhysicalAddr base_address,
                                       uint64_t length,
                                       EfiMemoryAttribute attributes);
} EfiMemoryAttributeProtocol;

#endif  // __MEMORY_ATTRIBUTE_PROTOCOL_H__
