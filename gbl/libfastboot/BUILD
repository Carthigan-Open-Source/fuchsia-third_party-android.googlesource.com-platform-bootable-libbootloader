# Copyright (C) 2024 The Android Open Source Project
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

load("@rules_rust//rust:defs.bzl", "rust_library", "rust_test")

package(
    default_applicable_licenses = ["@gbl//licensing:gbl_license"],
    default_visibility = ["//visibility:public"],
)

rust_library(
    name = "libfastboot",
    srcs = glob(["**/*.rs"]),
    crate_name = "fastboot",
    edition = "2021",
    deps = [
        "@gbl//libutils",
    ],
)

# Test fakes for downstream tests. `src/test_utils.rs` is also built into `libfastboot` under
# `cfg(test)` for libfastboot's own tests.
rust_library(
    name = "test_utils",
    testonly = True,
    srcs = ["src/test_utils.rs"],
    crate_features = ["standalone"],
    crate_name = "fastboot_test_utils",
    crate_root = "src/test_utils.rs",
    edition = "2021",
    deps = [
        ":libfastboot",
        "@gbl//libasync",
        "@gbl//libutils",
    ],
)

rust_test(
    name = "libfastboot_test",
    size = "small",
    crate = ":libfastboot",
    deps = [
        "@gbl//libasync",
    ],
)
