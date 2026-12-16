# Copyright (C) 2025 The Android Open Source Project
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

"""
Rules for creating local repositories by combining existing source directories
with custom BUILD files.
"""

load("@bazel_skylib//lib:paths.bzl", "paths")
load(":rust_crate_build_file.bzl", "rust_crate_build_file")

def _symlink_tree(repo_ctx, source_root):
    """Symlinks each file in the given directory tree into the repo root.

    The purpose of this (as opposed to just symlinking the root directly) is to
    allow removing or modifying individual files in our generated repo without
    touching the source repo.

    Args:
        repo_ctx: `repository_rule` context for the repo we're creating.
        source_root: path to the source dir to replicate in this repo via links.
    """
    relative_dirs_to_read = ["."]

    # Bazel doesn't allow infinite loops, just use a high enough number to cover
    # any realistic tree. Each loop iteration handles one layer of a directory.
    for _ in range(10000):
        if not relative_dirs_to_read:
            break

        relative_dir = relative_dirs_to_read.pop()
        source_dir = source_root.get_child(relative_dir)

        for source_path in source_dir.readdir():
            if source_path.basename == ".git":
                continue

            relative_path = paths.join(relative_dir, source_path.basename)

            # Add directories to the stack to process on a future iteration,
            # create symlinks to files. `repo_ctx.symlink` will automatically
            # create any required parent directories.
            if source_path.is_dir:
                relative_dirs_to_read.append(relative_path)
            else:
                repo_ctx.symlink(source_path, relative_path)

    # Verify that our loop count was sufficient to process every directory.
    if relative_dirs_to_read:
        fail("{}: failed to symlink entire source tree", repo_ctx.original_name)

def _gbl_new_local_repository_common_impl(repo_ctx, build_file, build_file_content):
    path = repo_ctx.workspace_root.get_child(repo_ctx.attr.path)
    if path.exists:
        # For simplicity, symlink the entire tree first and then explicitly
        # remove the symlinks the caller wants to exclude.
        _symlink_tree(repo_ctx, path)

        for path in getattr(repo_ctx.attr, "exclude_files", []):
            # Explicitly check that the deleted file existed; if it didn't then
            # the source repo might have significantly changed its structure and
            # the caller should re-examine the exclusion requests.
            if not repo_ctx.delete(path):
                fail("{}: excluded file {} does not exist", repo_ctx.original_name, path)

    if hasattr(repo_ctx.attr, "exist_marker_path") and repo_ctx.attr.exist_marker_path != "":
        marker_build_file = """
load("@bazel_skylib//rules:common_settings.bzl", "bool_setting")

bool_setting(
    name = "exist",
    build_setting_default = {},
    visibility = ["//visibility:public"],
)

config_setting(
    name = "exists",
    flag_values = {{":exist": "True"}},
)

config_setting(
    name = "not_exists",
    flag_values = {{":exist": "False"}},
)
""".format(path.exists)
        repo_ctx.file("{}/BUILD".format(repo_ctx.attr.exist_marker_path), marker_build_file)

    # Symlink the provided build file or use the given build file content. Also
    # allow neither, in case the repo already contains a top-level BUILD file
    # that we can use as-is.
    if build_file and build_file_content:
        fail("{}: cannot specify both build_file and build_file_content", repo_ctx.original_name)
    elif build_file:
        repo_ctx.file("BUILD", repo_ctx.read(repo_ctx.path(build_file)))
    elif build_file_content:
        repo_ctx.file("BUILD", build_file_content)

def _gbl_new_local_repository_impl(repo_ctx):
    _gbl_new_local_repository_common_impl(
        repo_ctx,
        repo_ctx.attr.build_file,
        repo_ctx.attr.build_file_content,
    )

gbl_new_local_repository = repository_rule(
    doc = """Assemble a new local repository with a custom top-level BUILD file

    Unlike "new_local_repository" from "@bazel_tools//tools/build_defs/repo:local.bzl",
    this supports excluding a set of files, which is commonly used when a repo already
    has Bazel build files but they don't work for our purposes and we need to define
    our own instead.
    """,
    implementation = _gbl_new_local_repository_impl,
    attrs = {
        "path": attr.string(
            mandatory = True,
            doc = "Path to the source repo, relative to the workspace root",
        ),
        "build_file": attr.label(doc = "Label of the build file to use"),
        "build_file_content": attr.string(doc = "Content of the build file to use"),
        "exclude_files": attr.string_list(doc = "List of files to exclude relative to root"),
        "exist_marker_path": attr.string(
            doc = "Optional path to create a marker BUILD file with `:exists` and `:not_exists` config settings indicating whether the source directory exists.",
            default = "",
        ),
    },
)

# Rust edition for a crate whose Cargo.toml doesn't declare one.
#
# Not "latest": a crate that omits `edition` is written for 2015, and building
# it as a newer edition can break it (e.g. new keywords, prelude changes). This
# matches both Cargo's and rustc's default.
_DEFAULT_CARGO_EDITION = "2015"

# Version for a crate whose Cargo.toml doesn't declare one. This matches both
# Cargo's and rules_rust's default.
_DEFAULT_CARGO_VERSION = "0.0.0"

def _cargo_edition(repo_ctx):
    """Returns the Rust edition declared in the crate's Cargo.toml.

    Args:
        repo_ctx: `repository_rule` context for the crate repo.

    Returns:
        The edition string, e.g. "2021", or `_DEFAULT_CARGO_EDITION` if the
        crate doesn't declare one.
    """
    return _cargo_package_value(
        repo_ctx,
        "edition",
        _get_quoted_year,
        "a quoted year",
    ) or _DEFAULT_CARGO_EDITION

def _cargo_version(repo_ctx):
    """Returns the version declared in the crate's Cargo.toml.

    rules_rust sets the `CARGO_PKG_VERSION*` environment variables from it.
    Some crates need the real value, e.g. thiserror-impl and serde_derive name
    the pregenerated `__private<CARGO_PKG_VERSION_PATCH>` module of their
    runtime crate after it.

    Args:
        repo_ctx: `repository_rule` context for the crate repo.

    Returns:
        The version without build metadata, e.g. "1.1.8" for "1.1.8+spec-1.1.0",
        or `_DEFAULT_CARGO_VERSION` if the crate doesn't declare one.
    """
    return _cargo_package_value(
        repo_ctx,
        "version",
        _get_quoted_version,
        "a quoted MAJOR.MINOR.PATCH version",
    ) or _DEFAULT_CARGO_VERSION

def _cargo_package_value(repo_ctx, key, parse, expected):
    """Returns a value from the `[package]` section of the crate's Cargo.toml.

    Args:
        repo_ctx: `repository_rule` context for the crate repo.
        key: The `[package]` key to read, e.g. "edition".
        parse: Function that returns the parsed TOML value, or None if the value
            isn't in the expected form.
        expected: Description of the expected form, for error messages.

    Returns:
        `parse(value)` for the declared value, or None if the crate doesn't
        declare `key`.

    Fails if Cargo.toml has no `[package]` section, or declares `key` in any
    form that `parse` rejects (e.g. `edition.workspace = true`).
    """
    source_dir = repo_ctx.workspace_root.get_child(repo_ctx.attr.path)
    if not source_dir.exists:
        # Some source dirs are optional and may be absent from the checkout.
        # The generated repo then has no sources, so the value is irrelevant.
        return None

    # We don't build with Cargo, but every vendored crate ships a Cargo.toml
    # and it's the source of truth for the crate's package metadata.
    cargo_toml = source_dir.get_child("Cargo.toml")
    if not cargo_toml.exists:
        fail("{}: {} has no Cargo.toml to read the `{}` from".format(
            repo_ctx.original_name,
            repo_ctx.attr.path,
            key,
        ))

    # This is not a full TOML parser; it only understands the simple
    # `key = "value"` form used by vendored (Cargo-normalized) crates and
    # fails on anything else rather than guessing.
    section = None
    has_package = False
    for line in repo_ctx.read(cargo_toml).splitlines():
        line = line.strip()
        if line.startswith("["):
            # Normalize e.g. "[ package ] # comment" to "[package]".
            section = _remove_toml_whitespace(line.partition("]")[0]) + "]"
            if section == "[package]":
                has_package = True
            continue

        if section != "[package]":
            continue

        line_key, sep, value = line.partition("=")
        if not sep:
            continue
        line_key = _remove_toml_whitespace(line_key)

        if line_key.startswith(key + "."):
            # e.g. `edition.workspace = true`.
            _cargo_toml_fail(repo_ctx, cargo_toml, "unsupported key `{}`".format(line_key))

        if line_key == key:
            value = value.strip()
            parsed = parse(value)
            if parsed == None:
                # e.g. `edition = { workspace = true }` or a trailing comment.
                _cargo_toml_fail(
                    repo_ctx,
                    cargo_toml,
                    "unsupported {} value `{}`, expected {}".format(key, value, expected),
                )
            return parsed

    if not has_package:
        _cargo_toml_fail(repo_ctx, cargo_toml, "no [package] section")

    return None

def _cargo_toml_fail(repo_ctx, cargo_toml, reason):
    """Fails with a parse error for the given Cargo.toml."""
    fail("{}: {}: {}".format(repo_ctx.original_name, cargo_toml, reason))

def _remove_toml_whitespace(s):
    """Returns `s` with all TOML whitespace (spaces and tabs) removed."""
    return s.replace(" ", "").replace("\t", "")

def _get_quoted_year(value):
    """Returns the 4-digit year in TOML string `value`, or None if it isn't one."""
    if (len(value) == 6 and
        value[0] in ("\"", "'") and
        value[-1] == value[0] and
        value[1:-1].isdigit()):
        return value[1:-1]
    return None

def _get_quoted_version(value):
    """Returns the version in TOML string `value`, or None if it isn't one.

    Accepts "MAJOR.MINOR.PATCH" with an optional "-PRE" suffix. Drops "+BUILD"
    metadata, which rules_rust would otherwise split into the patch version.
    """
    if len(value) < 2 or value[0] not in ("\"", "'") or value[-1] != value[0]:
        return None
    version = value[1:-1].partition("+")[0]
    numbers = version.partition("-")[0].split(".")
    if len(numbers) != 3:
        return None
    for number in numbers:
        if not number.isdigit():
            return None
    return version

def _gbl_rust_crate_repository_impl(repo_ctx):
    _gbl_new_local_repository_common_impl(
        repo_ctx,
        None,
        rust_crate_build_file(
            repo_ctx.original_name,
            rule = repo_ctx.attr.rule,
            crate_name = repo_ctx.attr.crate_name,
            deps = repo_ctx.attr.deps,
            proc_macro_deps = repo_ctx.attr.proc_macro_deps,
            features = repo_ctx.attr.crate_features,
            edition = _cargo_edition(repo_ctx),
            version = _cargo_version(repo_ctx),
            rustc_flags = repo_ctx.attr.rustc_flags,
            rustc_env = repo_ctx.attr.rustc_env,
            compile_data = repo_ctx.attr.compile_data,
            license_bsd_type = repo_ctx.attr.license_bsd_type,
            aliases = repo_ctx.attr.aliases,
        ),
    )

gbl_rust_crate_repository = repository_rule(
    doc = """Like gbl_new_local_repository but for crates.""",
    implementation = _gbl_rust_crate_repository_impl,
    attrs = {
        "path": attr.string(
            mandatory = True,
            doc = "Path to the source repo, relative to the workspace root",
        ),
        "rule": attr.string(
            doc = "Bazel Rust rule to build.",
            default = "rust_library",
        ),
        "crate_name": attr.string(doc = "name of the rust_library crate, same as name by default."),
        "deps": attr.string_list(doc = "The `deps` field."),
        "proc_macro_deps": attr.string_list(doc = "The `proc_macro_deps` field."),
        "rustc_flags": attr.string_list(doc = "The `rustc_flags` field."),
        "rustc_env": attr.string_dict(doc = "The `rustc_env` field."),
        "compile_data": attr.string_list(doc = "The `compile_data` field."),
        "license_bsd_type": attr.string_list(doc = "The `bsd_type` field for generate_license."),
        "aliases": attr.string_dict(doc = "The `aliases` field."),
        "crate_features": attr.string_list(doc = "The `crate_features` field."),
    },
)

def _gbl_dev_only_repository_impl(repo_ctx):
    repo_name = repo_ctx.original_name
    actual = repo_ctx.attr.actual
    aliases = [
        """alias(
    name = "{target}",
    actual = select(
        {{"@gbl//toolchain:dev": "{actual}//:{target}"}},
        no_match_error = "@{repo_name}//:{target} is dev-only and must not be used in prod builds",
    ),
    visibility = ["//visibility:public"],
)""".format(target = target, actual = actual, repo_name = repo_name)
        for target in repo_ctx.attr.targets
    ]
    repo_ctx.file("BUILD", "\n\n".join(aliases) + "\n")

gbl_dev_only_repository = repository_rule(
    doc = """Wraps targets from another repository behind a `@gbl//toolchain:dev` gate.

    Any prod target that depends on a wrapped target fails at analysis time with
    `no_match_error` even when the underlying repository is present on disk,
    while prod builds that omit the dependency never fetch the underlying
    repository.
    """,
    implementation = _gbl_dev_only_repository_impl,
    attrs = {
        "actual": attr.string(
            mandatory = True,
            doc = "Underlying repository name (e.g. `@zbi_ungated`).",
        ),
        "targets": attr.string_list(
            mandatory = True,
            doc = "Target names in `actual` to expose via dev-gated `alias` rules.",
        ),
    },
)
