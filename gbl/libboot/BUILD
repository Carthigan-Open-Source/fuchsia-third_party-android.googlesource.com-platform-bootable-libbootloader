# Copyright (C) 2023 The Android Open Source Project
#
# Licensed under the Apache License, Version 2.0 (the "License");
# you may not use this file except in compliance with the License.
# You may obtain a copy of the License at
#
#     http://www.apache.org/licenses/LICENSE-2.0
#
# Unless required by applicable law or agreed to in writing, software
# distributed under the License is distributed on an "AS IS" BASIS,
# WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
# See the License for the specific language governing permissions and
# limitations under the License.

load("@gbl//toolchain:gbl_workspace_util.bzl", "ANDROID_RUST_LINTS")
load("@rules_rust//rust:defs.bzl", "rust_library", "rust_test")

package(
    default_applicable_licenses = ["@gbl//licensing:gbl_license"],
    default_visibility = ["//visibility:public"],
)

rust_library(
    name = "libboot",
    srcs = glob(["**/*.rs"]),
    crate_name = "boot",
    edition = "2021",
    rustc_flags = ANDROID_RUST_LINTS,
    deps = [
        "@gbl//liberror",
        "@gbl//libsafemath",
        "@static_assertions",
        "@zerocopy",
    ] + select({
        "@gbl//toolchain:gbl_rust_uefi_aarch64": [
            "@gbl//libboot/aarch64_cache_helper:aarch64_cache_helper_staticlib",
        ],
        "@gbl//toolchain:gbl_rust_uefi_aarch64_debug": [
            "@gbl//libboot/aarch64_cache_helper:aarch64_cache_helper_staticlib",
        ],
        "//conditions:default": [],
    }) + select({
        "@gbl//toolchain:prod": [],
        "@gbl//toolchain:dev": ["@zbi"],
    }),
)

rust_test(
    name = "libboot_test",
    compile_data = [
        "@gbl//libboot/test/data:all",
    ],
    crate = ":libboot",
    rustc_flags = ANDROID_RUST_LINTS,
    visibility = ["//visibility:public"],
)
