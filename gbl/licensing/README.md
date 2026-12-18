# GBL Licensing Mechanisms

GBL uses mechanisms built into the Bazel build in order to verify licensing and
generate the combined `LICENSE` output file. As opposed to manually tracking
licenses, this provides automated enforcement that all software has license
attribution and that we're providing up-to-date license texts.

## Requirements

1. Each build target must provide an `applicable_licenses` field, either
   directly in the build target:

   ```
   rust_library(
       name = "foo",
       applicable_licenses = [":foo_license"],
       ...
   )
   ```

   or at the package level via `default_applicable_licenses`:

   ```
   package(
       default_applicable_licenses = [":foo_license"]
   )
   ```

2. The `license()` target used as `applicable_licenses` must provide:
   1. `package_name` which is globally unique

      Note: a `license()` target is unique to a package - even if two different
      dependencies use the same license kind and text, they should have unique
      `license()` declarations to ensure we are properly tracking and licensing
      all dependencies individually.

   2. `license_text` pointing to the file containing the full licensing text

   3. `license_kinds` with one or more license kinds

   For standard Android packages, prefer to use our `generate_license()` rule
   for declaring `license()` targets. This will automatically determine the
   correct `license_kinds` based on the Android `MODULE_LICENSE_*` marker files,
   making it less prone to human error or getting out-of-date.

## Procedure

The `merged_license()` Bazel rule produces a single `LICENSE` file containing
the merged (de-duplicated) license contents of the given target. We run this on
the GBL UEFI application targets to pick up all licenses of anything that
affects these binaries.

If this rule detects any of the expectations have been violated e.g. missing
license text or unsupported license kind, it will fail the build.

Host-only code that has no impact on the produced binaries, such as unittests,
does not need to be included in these licensing mechanisms.

## Release Branch Freeze

Android Settings ships a frozen per-major-release `LICENSE_prod` snapshot at
`platform/bootable/prebuilts/licenses/<major>/<arch>/LICENSE_prod`. Forked
release branches (`gbl-android<N>`) should set `summary_out` on each shipping
prod `merged_license()` target, check in golden JSON summaries under `gbl/efi/`,
and wire `frozen_license_test()` (`@bazel_skylib//rules:diff_test.bzl`) into
`@gbl//tests:tests_prod` (or `@gbl//tests` on older branches).

Because the summary hashes the full merged `LICENSE_prod` file, any change to
the merged license text (including upstream license text edits or formatter
changes, not just dependency changes) also fails the test and requires a
refresh and sync.

To generate or refresh a golden summary from the repo root of an ACK checkout
(omit `--config=gbl` on standalone `uefi-gbl-mainline`):

```shell
tools/bazel build --config=gbl @gbl//efi:LICENSE_<arch>_prod.summary.json
install -m 0644 \
    "$(tools/bazel cquery --config=gbl --output=files @gbl//efi:LICENSE_<arch>_prod.summary.json)" \
    bootable/libbootloader/gbl/efi/frozen_<arch>_prod_license.json
```
