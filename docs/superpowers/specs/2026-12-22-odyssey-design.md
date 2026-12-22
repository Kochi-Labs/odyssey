# Odyssey for Linux • Product and architecture proposal

22 December 2026 · Proposed for review · [Delivery plan](../plans/2026-12-22-odyssey.md)

**Decision requested before implementation** — Keep Odyssey a native Rust and GTK4 file manager. Let browsing pay only for the work the user can see. Ship optional features in a full native package, load them on demand, and keep a lean build usable without their dependencies. Require comparative evidence for speed, responsiveness, memory, reliability and data integrity.

## What a good release feels like

A person opens a folder of 100,000 files and starts typing immediately. They narrow results to documents containing a literal phrase, tag three without starring them, and reopen those files from a saved filter. Alt+P shows a PDF page or a video poster. They switch tabs while a preview is loading and never see or hear the previous file. They inspect an archive, extract selected entries, and open a shell in the destination. After an upgrade their tags, commands and folder preferences still work. All of this works by keyboard, with a screen reader and in a translated interface.

Use this as the end-to-end fixture. Include a malformed archive, a stale result, a missing codec and an offline share in a second run. Each failure must stay local to the affected operation. Back, Escape, selection and other tabs must remain usable.

## Starting point

Source snapshot at `55ba9d6697cd9a01358b0e389758beb7d119895e` plus a changing, uncommitted working tree on `codex/file-manager-workflows`. The table supplied for planning describes desired capabilities. It is not a release audit. These are observations from code, with tests still required on a stable revision.

| Capability | Evidence in this checkout | Release outcome | Plan |
|---|---|---|---|
| Large folders | Compact core rows, lazy GTK details, paired launch, scroll and million-file probes | Preserve ordinary browsing and bound foreground stalls under load | P0–P2, R1 |
| Full-text search | `src/search/content.rs` already validates literal local UTF-8 matches | Optional persistent acceleration, transparent scan fallback, visible coverage and erasure | S1–S3 |
| PDF | `src/inspect/thumbnail_cache.rs` reads desktop thumbnails | First page without a cache, paging, fit, zoom and Open With | V1–V2 |
| Video | Same cache path | Poster, duration, play, pause, seek, mute and volume on supported files | V1, V3 |
| Archives | `src/archive.rs` and in-progress codecs span more formats than the guide | Tested operation matrix, safe read-only formats and transactional writes | A1–A2 |
| Terminal | `src/terminal.rs` opens an external program in a local folder | Optional tab-local terminal with explicit session lifetime | T1–T2 |
| Extensions | `src/custom_actions.rs` already reviews executable actions | Versioned action packs, management, author guide and compatibility suite | E1–E2 |
| Tags and ratings | `src/places/library/stars.rs` stores tags and 0–5 ratings on starred items | Independent annotations, batch editing, filtering and recovery | M1–M3 |
| Localization | Some desktop and AppStream translations, English UI strings | Translatable runtime, reviewed catalogs, plurals, RTL and accessible controls | L1–L2 |
| Desktop | In-flight installer, default restoration, notifications, FileManager1 and distribution scripts | Verified installation, activation and removal across four desktops | D1–D2 |

## Architecture choice

| Approach | Benefit | Cost and disposition |
|---|---|---|
| Use KDE services throughout | Leverage a desktop's existing search, previews, metadata and plugins | Adds desktop-specific behavior and dependencies. Keep desktop interoperability at the boundaries. |
| Link every backend into the application and initialize at launch | Simple direct calls | Raises the startup and failure cost of unused features. Reserve in-process integration for trusted UI and bounded work. |
| **Extend current modules with on-demand backends** | Keeps list, search, jobs and tab ownership intact. Allows independent release gates. | Requires explicit cancellation, packaging and degraded-mode tests. Recommended. |

```text
GTK main context
  Window → Tabs → Tab → active Page → Directory → visible row bindings
                  │        ├─ Search panel → local walk + optional candidate lookup
                  │        ├─ Preview → cached thumbnail → restricted PDF/video child
                  │        └─ Selection → library annotations / reviewed action
                  └─ optional VTE session
  Existing Jobs → archive preflight → staged output → checked publication
  Desktop activation → existing URI validation → window or confirmation
  odyssey-core → headless rows, native enumeration and matching
```

Keep ownership local. A pane owns its search generation and selected preview. A tab owns one shell. An application process shares bounded admission for expensive previews and index construction. The existing operations UI owns queued file mutations. Simultaneous app processes coordinate via locks for persistent state. Introduce shared utilities only after two concrete call sites need the same behavior. No global plugin event bus, general-purpose daemon or row-level database hooks.

## Non-negotiable contracts

1. **Browsing.** Keep `odyssey-core` headless with `rustix` as its only direct runtime dependency. No new per-entry allocation, stat, content read, extension discovery or metadata lookup for ordinary name sorting. Zero new idle pollers or helper launches with features unused. Never wait for decoding, database work, a PTY or a filesystem walk on GTK.
2. **Freshness.** A result belongs to its originating page, request generation and file revision. On replacement, close, unmap or cancellation, retire the generation before accepting more callbacks. Bound queues and output. Report partial work explicitly. Never show a stale item in another pane.
3. **Privacy.** Index only explicitly chosen local roots. No implicit network retrieval, credential storage, file upload or automatic shell execution. Use native bytes for local identities and arguments, display strings for labels only. No searches, tags, paths, URIs, passwords or terminal content in diagnostics or benchmark artifacts. Use synthetic data.
4. **Persistence.** Disposable indexes live under `$XDG_CACHE_HOME/odyssey`. Durable annotations live under `$XDG_DATA_HOME/odyssey`. Preferences and user actions live under `$XDG_CONFIG_HOME/odyssey`. Follow existing GLib fallbacks. Private directories 0700 and files 0600 for new sensitive state. Protect against symlink substitution and concurrent writers. A cache reset must never remove annotations.
5. **Safety.** Use existing archive staging and source validation. Require an enforced isolation policy for rich document and media decoding. User-configured commands remain explicitly trusted programs with the user's permissions. Missing optional dependencies leave external open, external terminal and manual search available where the platform permits.
6. **Interaction.** Use existing actions, panels, menus, command finder and Operations. Preserve Ctrl+F, Ctrl+Shift+F, Alt+P, Ctrl+Shift+O and Ctrl+J. Every new feature needs an accessible name, keyboard path, visible focus, progress when slow, empty/error states and a way out. Keep translated strings separate from identifiers, URI schemes and config keys.
7. **Evidence.** Preserve current launch and million-file budgets. Report the full process cost of enabled features separately. Compare equivalent workloads on the same host. A faster count label alone does not establish the fastest file manager.

## Proposed scope decisions

- **Search** defaults to the scanner. Users choose folders, see storage cost, and can pause, rebuild or erase. Start with literal UTF-8 content. A token-only query language or PDF text extraction would change what “Containing text” means. Evaluate these later as separately named options.
- **Media** starts with the desktop cache. Rich previews are requested explicitly or enabled in preferences. Video never autoplays. Keep the existing image grid independent. For protected PDFs use Open With in the first release.
- **Metadata** stays private to Odyssey. Unstarring preserves annotations in the new model. Removing tags and ratings is explicit. No automatic edits to the user's files. No claim of compatibility with KDE's metadata database.
- **Terminal** starts in the active local pane. Browsing never writes commands into a shell. A hidden shell stays alive until explicitly closed. Unavailable platforms retain external launch where supported.
- **Extensions** start with versioned declarative command packs and a tested authoring path. Third-party in-process libraries, automatic downloads and a public marketplace are outside this release.
- **Portability** targets native Linux first. Validate feature availability in RPM, Debian and Flatpak individually. Avoid broadening sandbox permissions to reach host tools. The goal is comparable workflows across desktops. Exact Ark format parity, binary KDE plugin compatibility and translation volume require separate evidence.

These are proposed product decisions. The implementation plan includes reversibility and tests for each. No application change, migration, new installation, external issue or publication is authorized by this document.
