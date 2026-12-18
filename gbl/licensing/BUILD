# Copyright (C) 2026 The Android Open Source Project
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

load("@bazel_skylib//rules:write_file.bzl", "write_file")
load("@rules_license//rules:license.bzl", "license")
load("@rules_license//rules:license_kind.bzl", "license_kind")
load("@rules_python//python:defs.bzl", "py_binary")
load(":licenses.bzl", "frozen_license_test", "merged_license")

package(
    default_visibility = ["//visibility:public"],
)

py_binary(
    name = "license_formatter",
    srcs = ["license_formatter.py"],
)

# GBL code uses Apache 2.0.
license(
    name = "gbl_license",
    package_name = "GBL",
    license_kind = "@rules_license//licenses/spdx:Apache-2.0",
    license_text = "LICENSE",
)

# Android has a MODULE_LICENSE_BSD_LIKE marker which doesn't map directly to any
# particular license but can be treated as a general notice-type license.
#
# For GBL we only allow notice-type licenses so we don't need any explicit
# metadata indicating this (the upstream rules_license licenses do not provide
# this information either so this is consistent).
license_kind(
    name = "BSD-like",
)

# Smoke test exercising merged_license(summary_out = ...) + frozen_license_test()
# with unsorted third-party deps to verify sorting, dedup, and GBL exclusion.
license(
    name = "frozen_license_smoke_dep_b_license",
    package_name = "smoke_dep_b",
    license_kind = "@rules_license//licenses/spdx:Apache-2.0",
    license_text = "LICENSE",
    visibility = ["//visibility:private"],
)

license(
    name = "frozen_license_smoke_dep_a_license",
    package_name = "smoke_dep_a",
    license_kind = "@rules_license//licenses/spdx:Apache-2.0",
    license_text = "LICENSE",
    visibility = ["//visibility:private"],
)

genrule(
    name = "frozen_license_smoke_dep_b",
    testonly = True,
    outs = ["frozen_license_smoke_dep_b.txt"],
    applicable_licenses = [":frozen_license_smoke_dep_b_license"],
    cmd = "echo b > $@",
    visibility = ["//visibility:private"],
)

genrule(
    name = "frozen_license_smoke_dep_a",
    testonly = True,
    outs = ["frozen_license_smoke_dep_a.txt"],
    applicable_licenses = [":frozen_license_smoke_dep_a_license"],
    cmd = "echo a > $@",
    visibility = ["//visibility:private"],
)

genrule(
    name = "frozen_license_smoke_target",
    testonly = True,
    srcs = [
        ":frozen_license_smoke_dep_b",
        ":frozen_license_smoke_dep_a",
    ],
    outs = ["frozen_license_smoke_target.txt"],
    applicable_licenses = [":gbl_license"],
    cmd = "cat $(SRCS) > $@",
    visibility = ["//visibility:private"],
)

merged_license(
    name = "frozen_license_smoke_merged",
    testonly = True,
    out = "LICENSE_smoke",
    summary_out = "LICENSE_smoke.summary.json",
    visibility = ["//visibility:private"],
    deps = [":frozen_license_smoke_target"],
)

# Expected summary for LICENSE_smoke (GBL + smoke_dep_a + smoke_dep_b using
# gbl/licensing/LICENSE). Refresh from @gbl//licensing:LICENSE_smoke.summary.json
# if license_formatter.py output formatting changes intentionally.
write_file(
    name = "frozen_license_smoke_golden",
    testonly = True,
    out = "frozen_license_smoke_golden.json",
    content = [
        "{",
        '  "sha256": "978d2b08dc34f0649983ad7762f0b68767f61e392ae05ac4bcc98d9dd333f95f",',
        '  "third_party_packages": [',
        '    "smoke_dep_a",',
        '    "smoke_dep_b"',
        "  ]",
        "}",
        "",
    ],
    newline = "unix",
    visibility = ["//visibility:private"],
)

frozen_license_test(
    name = "frozen_license_smoke_test",
    actual = ":LICENSE_smoke.summary.json",
    expected = ":frozen_license_smoke_golden",
)
