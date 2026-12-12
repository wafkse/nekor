# Platform Support

This directory contains platform data, templates, and generated build inputs.

## Platform roots

A platform is registered by name and root directory in `nekor.toml`. Platform inheritance is also declared there through the optional `base` field. Platform data does not declare or discover parent files.

Each platform root may contain a `data` directory. Every `**/*.kdl` file below that directory contributes to the same platform layer. Files in one layer are merged strictly. Duplicate terminal definitions are rejected.

A derived platform overlays its resolved base platform. Inherited node annotations, scalar representation annotations, and structural forms remain constraints on derived values.

## Typed KDL data

Platform data uses KDL 2. Reserved numeric annotations such as `(u64)` preserve exact representation through parsing and template projection. Application node annotations such as `(virtual-address)` retain semantic identity for validation and tooling.

Lists use dashed child nodes so list identity does not depend on element count.

### Naming style

Platform data generally uses `snake_case` for structural tree nodes and `kebab-case` for leaf configuration keys and semantic annotations. This convention does not constrain the parser. The semantic document preserves names exactly as written in KDL.

MiniJinja templates use ordinary attribute traversal for structural nodes and bracket indexing for kebab-case leaves. For example, `kernel.schedule.queue["section-name"]` accesses the `section-name` leaf without introducing any name translation layer.

## Template expansion

MiniJinja templates use the `**/*.jinja` suffix. `cargo nekor platform --name <platform> template build` renders templates from the selected platform root against the fully resolved typed platform document.

The build system supplies `workspace()` and `platform()` functions to templates. Generated files are written beside their template source with the `.jinja` suffix removed.

## Kernel sections and the heart

The kernel heart consists of the minimal supervisor code and data that must remain
available in every address space, including restricted KPTI address spaces.
Use the platform's section names to mark inputs that belong to this contract.
Both x86-64 configurations export the same placement variables. Each stem below
has a `_SECTION` variable for the input name and `_START` and `_END` variables
for the names of the linker bounds. Bounds describe addresses, with an exclusive
end. Empty sections may have equal bounds.

| Environment stem | Ordinary input | Heart input | Contents |
| --- | --- | --- | --- |
| `KERNEL_CODE` | `.nekor.code` | `.nekor.heart.code` | Executable kernel code. The heart input is for code required during restricted execution. |
| `KERNEL_HOT_CODE` | `.nekor.hot.code` | `.nekor.heart.hot.code` | Frequently executed code. Each linker places these inputs before the corresponding general code. |
| `KERNEL_SCHEDULE_INTERRUPT_CODE` | `.nekor.schedule.interrupt.code` | `.nekor.heart.schedule.interrupt.code` | Interrupt code, including entry and return paths that must be executable under restricted mappings. |
| `KERNEL_DATA` | `.nekor.data` | `.nekor.heart.data` | Initialized writable data. Use the exact input name for this pair so read-only and zeroed inputs go to their own sections. |
| `KERNEL_HOT_DATA` | `.nekor.hot.data` | `.nekor.heart.hot.data` | Frequently accessed writable data. |
| `KERNEL_SCHEDULE_INTERRUPT_DATA` | `.nekor.schedule.interrupt.data` | `.nekor.heart.schedule.interrupt.data` | Interrupt data, including state used by restricted entry. |
| `KERNEL_DATA_READONLY` | `.nekor.data.readonly` | `.nekor.heart.data.readonly` | Immutable data, such as tables used by restricted entry. |
| `KERNEL_DATA_ZEROED` | `.nekor.data.zeroed` | `.nekor.heart.data.zeroed` | Writable storage initialized to zero. The linker emits these sections as `NOLOAD`. Place only zero-valid declarations here. |
| `KERNEL_PATCH_STORAGE` | `.nekor.patch` | `.nekor.heart.hotpatch` | Patchable code and associated support data. The hotpatch owner controls write and execute transitions and the reachability of branch targets. |
| `KERNEL_LOCAL` | `.nekor.local` | `.nekor.heart.local` | Initializers in the LOCAL template. Restricted mappings use the heart prefix of each processor's runtime copy. |
| `KERNEL_SCHEDULE_QUEUE` | `.nekor.schedule.queue` | | Ordinary scheduler queue registrations. |
| `KERNEL_SCHEDULE_ISOLATE` | `.nekor.schedule.isolate` | | Ordinary scheduler Isolate storage. |
| `KERNEL_DOMAIN_STORAGE` | `.nekor.domain` | | Shared domain storage, with alignment determined by its declarations. |

Add `_HEART` to the stem before the suffix to select the heart input or bounds.
Use `#[nekor_platform::heart]` on a function or writable static. Add `(hot)`
for hot code or hot data. Use `#[nekor_platform::heart(readonly)]` on a static
whose type implements `zerocopy::Immutable`. A static that uses interior
mutability belongs in writable data even when declared without `mut`.
The attribute keeps statics emitted and gives Rust function bodies
`#[inline(never)]` so calls can reach the linked body. Functions still need a
reference or export. For a processor-local declaration, import
`nekor_aal_local::local::Local` and use `#[derive(Local)]` with
`#[local(constructor = new, heart)]`.

Assembly and declarations that need a specific input, such as interrupt code
or zeroed storage, can use the appropriate `_SECTION` variable directly.
The linker keeps explicit placement inputs. Most of the paired inputs also
accept dot-separated subsections. Initialized data and domain storage use
exact names. The declaration owner must ensure that reachable code and data
are available whenever the declaration is used under a restricted root.

Each heart section precedes its ordinary counterpart. The linker rounds the
heart end to the platform page size and honors the ordinary section's alignment.
This keeps the pair adjacent up to required alignment padding, with independent
pages for KPTI. The kernel script assigns code, writable data, read-only data
and patch storage to their respective load segments. A load segment can contain
both members of a pair, so the restricted mapping must use the heart bounds.
The LOCAL pair is collected into one `PT_TLS` template with an internal page
boundary. Usermode follows host ELF permissions and preserves operating-system
TLS separately.

`KERNEL_PATCH_PATCHSITE_SYMBOL` names the existing hotpatch symbol namespace.
Patchsites, diversion trampolines, and Jumpout zones use heart patch storage
by default. Use `KERNEL_PATCH_JUMPOUT_ANCHOR_SECTION` for a Jumpout anchor and
`KERNEL_PATCH_JUMPOUT_SECTION` for its assembly body. The delegation ABI adapter
uses heart code. A delegate called under a restricted root must place its own
implementation and dependencies in memory available to that root.

Boot protocol variables identify boot records and feature data. Linkage and
boot-only sections keep their own lifetimes and placement rules. Verify heart
availability using the final segments, relocations, reachable code and data,
and effective mapping permissions.
