/*
 * Copyright (C) 2025 The Android Open Source Project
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

//! Test cases for `liblp` using `AvbSHA256` from `libavb`, with shared helpers for the per-module
//! test files.

extern crate avb_sysdeps;
extern crate boringssl_sysdeps;

mod builder_test;
mod import_test;
mod parser_test;
mod resize_test;
mod serializer_test;

use avb_bindgen::{avb_sha256_final, avb_sha256_init, avb_sha256_update, AvbSHA256Ctx};
use core::mem::size_of;
use liblp::{
    HashOps, LiblpError, LpMetadata, LpMetadataGeometry, MetadataBuilder, LP_METADATA_GEOMETRY_SIZE,
};
use zerocopy::{ByteSlice, IntoBytes};

fn resize_partition<B: ByteSlice>(
    m: &LpMetadata<B>,
    name: &str,
    sz: u64,
    h: &mut impl HashOps,
    out: &mut [u8],
) -> Result<usize, LiblpError> {
    let mut b = MetadataBuilder::from_metadata(m)?;
    b.resize_partition(name, sz)?;
    b.export(h, out)
}

#[derive(Default)]
struct AvbHashOps {
    ctx: AvbSHA256Ctx,
}

impl HashOps for AvbHashOps {
    fn sha256_init(&mut self) {
        // SAFETY: `&mut self.ctx` is a valid pointer to an `AvbSHA256Ctx` with exclusive
        // access, which `avb_sha256_init()` initializes.
        unsafe {
            avb_sha256_init(&mut self.ctx);
        }
    }

    fn sha256_update(&mut self, data: &[u8]) {
        // SAFETY: `self.ctx` is an initialized `AvbSHA256Ctx` owned by `self`, and `&mut self`
        // guarantees exclusive access. `data` is valid to read for `data.len()` bytes.
        unsafe {
            avb_sha256_update(&mut self.ctx, data.as_ptr(), data.len());
        }
    }

    fn sha256_final(&mut self) -> [u8; 32] {
        // SAFETY: `self.ctx` is an initialized `AvbSHA256Ctx` owned by `self`, and `&mut self`
        // guarantees exclusive access.
        unsafe {
            avb_sha256_final(&mut self.ctx);
        }
        self.ctx.buf
    }
}

/// Builds a `super_empty.img` blob: `geom` at offset 0 followed by the metadata `slot` at offset
/// `LP_METADATA_GEOMETRY_SIZE`.
fn super_empty_image(geom: &LpMetadataGeometry, slot: &[u8]) -> Vec<u8> {
    let mut image = vec![0u8; LP_METADATA_GEOMETRY_SIZE as usize + slot.len()];
    image[..size_of::<LpMetadataGeometry>()].copy_from_slice(geom.as_bytes());
    image[LP_METADATA_GEOMETRY_SIZE as usize..].copy_from_slice(slot);
    image
}

const TEST_DATA_PATH: &str = "../gbl+/liblp/testdata";
