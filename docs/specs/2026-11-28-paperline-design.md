# Paperline: design specification

| | |
|---|---|
| Status | Draft for review |
| Date | 2026-11-28 |
| Repository | `DanielTylerReece/Paperline` (public), licence AGPL-3.0-or-later |
| Scope | v1 (milestones M0-M5) and the v2 boundary |
| Basis | Research notes R1-R5 (not published): R1 official desktop app feature inventory, R2 sync protocol, R3 document formats, R4 rendering/threading/performance stack, R5 fonts. UI mockups from the project's "Final" design canvas, described in words in §4 |

**Evidence marks.** Statements carried from the research notes keep their confidence. **[C]** confirmed from source code, a primary document or a measurement. **[I]** inferred: consistent with all evidence, not proven, must be verified before anything depends on it. **[?]** open, listed in §20. Unmarked statements are design decisions made by this spec.

**Keywords.** MUST, MUST NOT, SHOULD and MAY have their RFC 2119 meanings.

**Terminology.**

| Term | Meaning |
|---|---|
| Server | The sync service: a self-hosted rmfakecloud instance (primary) or the official reMarkable cloud (secondary) |
| Document | One library entry identified by a UUID: notebook, PDF, EPUB, folder (`CollectionType`) or Methods template (`TemplateType`) |
| Blob | An immutable file stored on the server under the lowercase hex SHA-256 of its bytes |
| Doc index | A document's `<id>.docSchema` blob listing its file blobs |
| Root, root index | The single mutable pointer `{hash, generation}` and the `root.docSchema` blob it names |
| Generation | The opaque i64 version of the root pointer used for compare-and-set (CAS) |
| Page file | A page's `<doc>/<pageId>.rm` file, format v6, a full-state CRDT snapshot |
| Intent | A user edit recorded at the level of meaning ("add this stroke to layer L", "rename to X"), before ids and bytes exist |
| Edit class | A group of write operations enabled or disabled together by a feature flag (§7.3): `meta`, `pages`, `ink`, `text`, `layers`, `images`, `groups` |
| Note page | A page with no `redir` value: not backed by a PDF/EPUB page |
| Tablet | The user's reMarkable device. v1 targets the reMarkable 2 on software 3.27 or later |

---

## 1. Overview and goals

Paperline is a Linux-native desktop client for reMarkable tablets. It reads, organises, renders, edits, transcribes and searches the documents a tablet syncs through a server. The core is a Rust workspace; the UI is Qt 6 Quick (QML plus one custom C++ scene-graph item) bridged with KDAB cxx-qt and built with CMake and Corrosion.

**Primary deployment:** a self-hosted rmfakecloud server on the user's LAN, with the tablet switched to it over Wi-Fi. **Secondary:** the official reMarkable cloud.

| # | Goal | Measured by |
|---|---|---|
| G1 | Feature parity with the official desktop app 3.29 as inventoried in R1, minus the exclusions in §2 | Requirement tables in §3, each traced to an R1 section |
| G2 | Beyond parity: ink drawing for every pen type, eraser and area erase, typed-text placement, layout tools (snap, align/distribute, grid, guides, rulers), an inspector, layer and page operations, AI transcription of pages, notebooks and selected regions, and one search across names, typed text, PDF/EPUB text and transcriptions | §3.5, §3.9, §3.8 |
| G3 | Never lose or corrupt user data: lossless format handling, verified uploads, CAS-protected commits, a durable local journal, quarantine instead of overwrite | §6, §7, §13; fault-injection tests in §15 |
| G4 | Responsive at all times: the GUI thread never blocks; concrete frame, latency and memory budgets | §5.5, §14 |
| G5 | Private by default: no telemetry, AI only on explicit request, secrets only in the system keyring | §9.7, §12 |
| G6 | A public repository that never contains secrets or personal documents | §12.4, §16 |
| G7 | Measured engineering: TDD for core logic, every public function benchmarked for time and allocations, regression gates in CI | §15, §16 |
| G8 | First-class Linux packaging: AUR, AppImage and Flatpak, all built in CI | §17 |

**Platform targets.** Linux x86-64, Wayland first with X11 fallback, KDE Plasma 6 as the reference desktop. Any desktop that provides the freedesktop Secret Service works; KWallet 6 provides it on Plasma 6. Qt 6.12, cxx-qt 0.10 (R4).

**Tablet targets.** Reading: reMarkable 2 on software 3.27+ (R3's evidence base), and Paper Pro / Paper Pro Move pages where the format is the same [I]. Writing: each edit class only after the on-device validation protocol (§7.4) passes for that class on a reMarkable 2. Paper Pro and Paper Pro Move editing stays disabled until validated on those devices.

**Server targets.** rmfakecloud at a pinned release (R2 was researched at v0.0.32 + 2 commits); the official cloud through its fixed hosts with overrides.

---

## 2. Non-goals

| Excluded | Reason |
|---|---|
| Any USB feature: USB networking, the tablet's USB web interface, USB device recovery and firmware flashing (the official app's Windows-only Recovery) | Decided: the tablet is reached over Wi-Fi only. Recovery is dropped, not deferred |
| Screen share in v1 | Deferred to v2 (§18) |
| Storage integrations (Drive, Dropbox, OneDrive, WebDAV), messaging, calendar, send-by-email | Not in the official desktop app (R1 §6, R1 §10). Tablet-side features |
| Redirecting the official desktop app (hosts files, RMHook) | Paperline is its own client |
| Re-paginating EPUBs or changing EPUB text settings | The tablet's pagination is the anchor for annotations (R3 §4). Paperline renders the PDF the tablet generated |
| Shipping, extracting, or loading reMarkable's proprietary fonts, icon fonts, built-in template images or brush textures | Licence (R5 §7, R3 §5.3, R4 §2.2). No font override feature targeted at reMarkable fonts |
| A derivative metric-compatible font | Decided: closest open fonts, accepting the line-break mismatch in §8.9 |
| Telemetry, crash upload, sync reports to the server, in-app update checks | Privacy. Packaging channels deliver updates |
| Background or automatic AI transcription | AI runs only on explicit request |
| Sync 1.0 accounts (`sync:default` scope) | Refused with instructions (R2 S15) |
| The legacy signed-URL blob flow and `/doc/v2/files` | Not needed; the full protocol gives parent control and ids (R2 §3.6, R2 §4.5) |
| Windows and macOS builds | Linux-native project |
| Operating a server | rmfakecloud deployment is a separate sub-project (§18.1) |
| Handwriting search through the official cloud's `search/v1` | Not in the official desktop app; v2 candidate |
| Several accounts at once | v1 holds one server account per installation, like the official app |
| Faithful layout of non-Latin typed text | Tablet fallback fonts unknown (R5 §9) |

---

## 3. Requirements

Each requirement has an ID, a release (v1 or v2), a source in R1 (or "new" for Paperline additions) and, for writes, the edit class that gates it (§7.3). A write requirement is met only when its class is enabled; until then the control is present and disabled with an explanation.

### 3.1 Library and organising (R1 §1)

| ID | Requirement | Rel | Gate | Source |
|---|---|---|---|---|
| LIB-01 | Library views: Files (folder tree), Favorites, Tags, Trash; type filters All / Notebooks / PDF / EPUB / Folders with live counts | v1 | | R1 §1 |
| LIB-02 | Folder navigation with breadcrumb and Back | v1 | | R1 §1 |
| LIB-03 | Create folder (Ctrl+Shift+N) with a naming dialog | v1 | `meta` | R1 §1 |
| LIB-04 | Create notebook (Ctrl+N): name, cover choice (Last page visited / First page), portrait, Blank template, page size from the "New notebook page size" setting | v1 | `meta` (needs V17) | R1 §1 |
| LIB-05 | Add quick sheet (Ctrl+O): append a page to the Quick sheets notebook, creating it if absent | v1 | `pages` | R1 §1 |
| LIB-06 | Rename documents and folders | v1 | `meta` | R1 §1 |
| LIB-07 | Move (Ctrl+Shift+M) via a folder picker, or by dragging onto a folder; refuse cycles and moves into Trash through Move | v1 | `meta` | R1 §1, R2 §5 |
| LIB-08 | Cut / copy / paste documents (Ctrl+X/C/V). Copy clones the entry under a new UUID; pasting into the folder the items came from is blocked, as on the tablet | v1 | `meta` | R1 §1 |
| LIB-09 | Multi-select (click, Shift, Ctrl, Ctrl+A), arrow-key focus, Delete/Backspace moves the selection to Trash | v1 | `meta` for delete | R1 §1 |
| LIB-10 | Sort by name, last modified, last opened, date created, file size, page count, date removed (Trash only), ascending or descending, persisted per view | v1 | | R1 §1 |
| LIB-11 | Grid and list views; grid zoom Ctrl++ / Ctrl+− / Ctrl+0, persisted | v1 | | R1 §1 |
| LIB-12 | Thumbnails generated locally (never uploaded) and status badges: downloading, uploading, pending changes, error, quarantined, archived (official cloud), new | v1 | | R1 §1, R3 §1.6 |
| LIB-13 | Open a document in its own window; one window per document | v1 | | R1 §1 |
| LIB-14 | Cloud-limit warning ("documents stop syncing after 50 days of inactivity") on the official cloud for accounts without Connect, dismissible | v1 | | R1 §1 |
| LIB-15 | Context menu: Open in new window, Export, Favorite, Rename, Restore (Trash), Cut, Copy, Tag, Move to Trash | v1 | per item | R1 §1 |
| LIB-16 | Viewing a document MUST NOT write to the server (no `lastOpened` / `lastOpenedPage` updates). Last-opened sort uses server values plus a local record | v1 | | new |

### 3.2 Tags, favorites, trash (R1 §2)

| ID | Requirement | Rel | Gate | Source |
|---|---|---|---|---|
| TAG-01 | Favorite toggle on documents, folders, books, quick sheets; Favorites view | v1 | `meta` | R1 §2 |
| TAG-02 | Tag documents and folders from a tag picker with inline "New tag" | v1 | `meta` | R1 §2 |
| TAG-03 | Tag pages from the filmstrip, page overview or page context menu | v1 | `pages` | R1 §2 |
| TAG-04 | Tags view with tabs All / Pages (n) / Documents (n) and a filter combining several tags | v1 | | R1 §2 |
| TAG-05 | Move to Trash; Restore to the original parent (recorded locally at trash time; root if unknown) | v1 | `meta` | R1 §2, R2 §5 |
| TAG-06 | Delete permanently and Empty Trash, with confirmation "deleted permanently across all your synced devices"; folder purges include all descendants in the same commit | v1 | `meta` | R1 §2, R2 §5 |
| TAG-07 | Read both tag encodings (objects with timestamps, legacy plain strings); write the object form | v1 | | R2 §4.3 |

### 3.3 Reading and viewing (R1 §3)

| ID | Requirement | Rel | Source |
|---|---|---|---|
| VIEW-01 | Open notebooks, PDFs and EPUBs: handwriting, typed text, PDF background, EPUB (through the tablet-generated PDF), text highlights, inserted note pages, native images | v1 | R1 §3 |
| VIEW-02 | On-demand download of payloads with progress; actions that need the payload are blocked with an explanation while it downloads | v1 | R1 §3 |
| VIEW-03 | Page navigation: previous/next, PgUp/PgDn, Home/End, arrow keys; transient "Page x of y" | v1 | R1 §3 |
| VIEW-04 | Zoom in/out/reset (Ctrl++ / Ctrl+− / Ctrl+0), Fit width, Fit height, Fit page; wheel scroll; pan lock | v1 | R1 §3 |
| VIEW-05 | Fullscreen (F11) | v1 | R1 §3 |
| VIEW-06 | Page overview grid with its own zoom, multi-select and context menu | v1 | R1 §3 |
| VIEW-07 | Layers panel: list layers, toggle visibility, template row, PDF background row, typed-text row (§4.4.5) | v1 | R1 §3 |
| VIEW-08 | Show / hide template (view toggle, local) | v1 | R1 §3 |
| VIEW-09 | Follow internal PDF links and open URLs (URLs open in the default browser after a hover preview of the target) | v1 | R1 §3 |
| VIEW-10 | Select and copy text from PDF and EPUB pages (glyph-accurate, via MuPDF structured text) | v1 | R1 §3 |
| VIEW-11 | Password-protected PDFs: prompt to open and to export; password held in memory for the session only | v1 | R1 §3 |
| VIEW-12 | "Update Paperline to view" for format versions newer than supported; "Unable to view" with the reason for broken files | v1 | R1 §3 |
| VIEW-13 | Archived (cloud-only) documents on the official cloud: show the marker; content not available | v1 | R1 §3 |
| VIEW-14 | Window title "Paperline — <document>"; per-window size persisted; minimum 840×800 | v1 | R1 §3 |
| VIEW-15 | In-document find (Ctrl+F): PDF/EPUB text and typed text, "Page only" option, Return / Shift+Return next/previous, highlighted hits, "Searching page x of y" | v1 | R1 §7 |

### 3.4 Editing with official-app parity (R1 §4)

| ID | Requirement | Rel | Gate | Source |
|---|---|---|---|---|
| EDIT-01 | Typed text on note pages only (as on the tablet); cursor movement and keyboard selection | v1 | `text` | R1 §4 |
| EDIT-02 | Paragraph styles: Title Ctrl+1, Subheading Ctrl+2, Subheading 2 Ctrl+3, Body Ctrl+4, Bullets Ctrl+5, Numbered Ctrl+6, Checkboxes Ctrl+7, including nested list levels | v1 | `text` | R1 §4, R3 §2.4 |
| EDIT-03 | Inline bold (Ctrl+B) and italic (Ctrl+I) | v1 | `text` | R1 §4 |
| EDIT-04 | Toggle checkboxes by clicking | v1 | `text` | R1 §4 |
| EDIT-05 | Rich clipboard (cut, copy, paste with formatting); paste without formatting (Ctrl+Shift+V); paste PDF text into notebooks | v1 | `text` | R1 §4 |
| EDIT-06 | Undo / redo (Ctrl+Z; Ctrl+Y and Ctrl+Shift+Z) across every edit class | v1 | per class | R1 §4 |
| EDIT-07 | Selection of strokes, images and text blocks: rectangle and lasso; drag to move, corner handles to scale, rotation handle with angle snapping, arrow-key nudge; Cut / Copy / Duplicate / Delete | v1 | `ink`; `images` for images, `text` for text blocks | R1 §4 |
| EDIT-08 | Insert images by drag and drop (up to 25 PNG/JPG per drop, cascaded) and by paste | v1 | `images` | R1 §4 |
| EDIT-09 | Layers: add (limit 5), rename, move up/down, merge down, delete, set current | v1 | `layers` | R1 §4 |
| EDIT-10 | Add page into notebooks, PDFs and EPUBs (inserted note pages) | v1 | `pages` | R1 §4 |
| EDIT-11 | Page operations: duplicate, delete, drag-reorder, cut/copy/paste within a document; cut/copy/paste of note pages between documents; tag pages. In EPUBs only inserted note pages are editable | v1 | `pages` | R1 §4 |
| EDIT-12 | Per-page limit messages when a page exceeds supported size (stroke-count limit equivalent to the tablet's; value: §20 Q29) | v1 | | R1 §4 |
| EDIT-13 | Convert handwriting to text, for a page (result added as a new page, as in the official app) or a selection (pasted in place) — implemented by transcription (§9) | v1 | `text` | R1 §8 |

### 3.5 Drawing, layout and inspector (Paperline additions)

| ID | Requirement | Rel | Gate | Source |
|---|---|---|---|---|
| DRAW-01 | Pen tools for every tablet pen type: Ballpoint, Fineliner, Marker, Pencil, Mechanical pencil, Highlighter, Calligraphy, Paintbrush, Shader | v1 | `ink` | new; R3 §2.6 |
| DRAW-02 | Colours from the tablet palette (black, grey, white, blue, red, green, cyan, magenta, yellow) and the highlighter colours (written as ARGB with colour code 9) | v1 | `ink` | R3 §2.6 |
| DRAW-03 | Width presets Fine / Medium / Thick (the tablet's size presets "1/2/3") and a pressure-sensitivity toggle; pressure and tilt from graphics tablets, constant mid pressure from a mouse | v1 | `ink` | new |
| DRAW-04 | Eraser (whole-stroke by default; partial erase as an option after V05 passes) and area erase (removes strokes intersecting a drawn region) | v1 | `ink` | new |
| DRAW-05 | Typed-text placement: create the page's text block by clicking with the Text tool; move it and change its width | v1 | `text` (needs V08) | new |
| DRAW-06 | Snap to grid, guides, page edges and centre, and other items' edges and centres; Alt suspends snapping while held | v1 | `ink` | new |
| DRAW-07 | Align (left, horizontal centre, right, top, middle, bottom) and distribute (horizontal, vertical) a selection | v1 | `ink` | new |
| DRAW-08 | Grid overlay, rulers in millimetres, guides dragged out of the rulers; all view-local, never synced | v1 | | new |
| DRAW-09 | Inspector with tabs Design / Page / Info (§4.4.5): selection geometry X/Y/W/H/R/O, Arrange, Text, Layers with visibility and lock | v1 | per field | new |
| DRAW-10 | Group selected items into a sub-group | v1 | `groups` (needs V13) | new |
| DRAW-11 | Box- or lasso-select a region and transcribe it (§9) | v1 | none (read) | new |

### 3.6 Import (R1 §5)

| ID | Requirement | Rel | Gate | Source |
|---|---|---|---|---|
| IMP-01 | Import dialog (Ctrl+I in the library) for `*.pdf *.epub *.rmdoc`, multiple files | v1 | `meta` | R1 §5 |
| IMP-02 | Drag and drop onto the window or a folder; other types rejected with "PDF, EPUB and RMDOC files are supported" | v1 | `meta` | R1 §5 |
| IMP-03 | `.rmdoc` import with ids rewritten to a fresh UUID and parent/visibleName/lastModified patched | v1 | `meta` (needs V19) | R1 §5, R2 §4.1 |
| IMP-04 | Import progress "Importing (x of y)"; files over 100 MB warn before upload | v1 | | R1 §5 |

### 3.7 Export (R1 §6)

| ID | Requirement | Rel | Source |
|---|---|---|---|
| EXP-01 | Export to PDF (Ctrl+E): one document to a file, several to a folder | v1 | R1 §6 |
| EXP-02 | Export to PNG or SVG: one document, one file per page | v1 | R1 §6 |
| EXP-03 | Keep password protection on PDF export of protected documents | v1 | R1 §6 |
| EXP-04 | Export selected pages | v1 | R1 §6 |
| EXP-05 | Export as reMarkable bundle `.rmdoc` (Ctrl+Shift+E) | v1 | R1 §6 |
| EXP-06 | Export a transcription as Markdown | v1 | new |

### 3.8 Search (R1 §7 plus additions)

| ID | Requirement | Rel | Source |
|---|---|---|---|
| SRCH-01 | Search palette (Ctrl+K) over names, typed text, PDF/EPUB text and transcriptions, with source tabs, filters and preview (§4.6, §10) | v1 | new |
| SRCH-02 | Ctrl+F in the library opens the palette scoped to Names in the current view (the official library search); Ctrl+F in a document opens in-document find (VIEW-15) | v1 | R1 §7 |
| SRCH-03 | Handwriting is searchable only through transcriptions; the palette states how many pages are untranscribed | v1 | new |
| SRCH-04 | Handwriting search through the official cloud's `search/v1` index (`hws` scope) | v2 | R2 §8.2 |

### 3.9 Transcription (replaces R1 §8 server conversion)

| ID | Requirement | Rel | Gate | Source |
|---|---|---|---|---|
| AI-01 | Providers: OpenAI, Anthropic, Google, OpenRouter, Ollama, generic OpenAI-compatible endpoint | v1 | | new |
| AI-02 | On demand only: transcribe a selection (box or lasso), a page, or a whole notebook | v1 | | new |
| AI-03 | Results cached by image hash + provider + model + prompt version; re-run with a stronger model | v1 | | new |
| AI-04 | Cost per request and per provider per month; monthly spend caps for cloud providers | v1 | | new |
| AI-05 | Review and edit before use: Copy, Export Markdown, Insert as typed text on the page, Add as new page | v1 | `text` for insert | new; R1 §8 |
| AI-06 | Transcription language hint (the official app's conversion-language setting) | v1 | | R1 §8 |
| AI-07 | OpenRouter requests send provider routing `data_collection: "deny"` | v1 | | new |

### 3.10 Screen share (R1 §9)

| ID | Requirement | Rel | Source |
|---|---|---|---|
| SHARE-01 | Accept a tablet's screen-share invitation; share window sized to the device aspect ratio, following rotation, with the pointer overlay; join active session; disconnect handling | v2 | R1 §9 |

### 3.11 Templates (R1 §11)

| ID | Requirement | Rel | Gate | Source |
|---|---|---|---|---|
| TPL-01 | Render page backgrounds: Methods templates from their synced `.template` JSON; built-in templates as clean-room approximations keyed by name | v1 | | R1 §11, R3 §5 |
| TPL-02 | Show / hide template (VIEW-08) | v1 | | R1 §11 |
| TPL-03 | Change the template of a note page (writes the template name; the tablet renders its own asset) | v1 | `pages` | new |

### 3.12 Account, pairing, sync (R1 §12)

| ID | Requirement | Rel | Source |
|---|---|---|---|
| ACC-01 | Pair with a one-time code (8 characters) against rmfakecloud (base URL) or the official cloud | v1 | R1 §12, R2 §2 |
| ACC-02 | Device token stored in the keyring; user token refreshed proactively and on 401; device token never discarded on transient errors | v1 | R2 §2.5 |
| ACC-03 | Detect an account with no synced tablet ("No documents yet: has your tablet synced to this server?") | v1 | R1 §12 |
| ACC-04 | Account info: server type, account name, subscription level when the server reports it | v1 | R1 §12 |
| ACC-05 | Unpair (log out) with confirmation "removes this server's documents from Paperline"; that account's cache and catalogue are deleted (transcriptions and the cost ledger are kept unless "Also delete transcriptions" is ticked); pending edits block unpair until committed or explicitly discarded | v1 | R1 §12 |
| ACC-06 | Automatic two-way sync: notifications plus polling (§6.6) | v1 | R1 §12 |
| ACC-07 | "Verify library": local check of the cache and catalogue against the server root; no report is sent | v1 | R1 §12 |
| ACC-08 | Offline indicator; cached library stays browsable and editable (§6.5) | v1 | R1 §12 |
| ACC-09 | Downgrade detection: refuse to open local data written by a newer Paperline | v1 | R1 §12 |
| ACC-10 | Server endpoints configurable (rmfakecloud base URL; official hosts overridable) | v1 | R1 §12 |

### 3.13 Settings and lifecycle (R1 §13)

| ID | Requirement | Rel | Source |
|---|---|---|---|
| SET-01 | Settings screen with cards Account & sync, Tablet connection, AI providers, Appearance, Keyboard shortcuts (§4.7); no performance or cache tunables | v1 | new |
| SET-02 | UI language: follows the system locale; Qt translation infrastructure; English shipped (other languages: §20 Q25) | v1 | R1 §13 |
| SET-03 | New notebook page size: reMarkable 1/2 (1404×1872), Paper Pro (1620×2160), Paper Pro Move (954×1696); default from the detected tablet model | v1 | R1 §13 |
| SET-04 | Help: documentation link, What's new dialog from bundled release notes, "Report a problem" (opens the issue tracker; attaching a scrubbed debug bundle is a separate explicit choice) | v1 | R1 §13 |
| SET-05 | About: version, commit, Qt version, licences, link to the corresponding source | v1 | R1 §13 |
| SET-06 | Theme Light / Dark / Match system; reduced motion follows the system animation setting | v1 | new |
| SET-07 | Every shortcut rebindable, with conflict detection and Reset all | v1 | new |

### 3.14 Tablet tasks (new)

| ID | Requirement | Rel | Source |
|---|---|---|---|
| DEV-01 | Tablet address setting (IP or hostname); when empty, discovery via the server's view of the device if available, then a LAN scan | v1 | new |
| DEV-02 | SSH (implemented in Rust) to the tablet over Wi-Fi | v1 | new |
| DEV-03 | Tablet backup to a local folder, verified by hash | v1 | new |
| DEV-04 | Re-enable the rmfakecloud proxy after a tablet software update | v1 | new |
| DEV-05 | Every write to the tablet is an explicit user action, preceded by a verified backup | v1 | new |

### 3.15 Non-functional requirements

| ID | Requirement | Section |
|---|---|---|
| NFR-01 | GUI thread never blocks on I/O, parsing, rendering, tessellation, hashing, SQLite or keyring access | §5.5 |
| NFR-02 | Performance budgets in §14 are met on the reference machine and enforced in CI where deterministic | §14, §16 |
| NFR-03 | Secrets only in the Secret Service; never in files, logs, environment, argv, crash output or the repository | §12 |
| NFR-04 | Logs never contain secrets or document content | §13.3 |
| NFR-05 | No outbound request without a configured server, a user action, or a documented background sync | §9.7, §12 |
| NFR-06 | Accessibility: every control keyboard-reachable with an accessible name; WCAG AA contrast for text in both themes | §4.11 |
| NFR-07 | All untrusted input (server responses, documents, provider responses, tablet output) parsed without panics; parsers fuzzed | §15 |

---

## 4. UI specification

The screens follow the "Final" page of the design canvas. All screens use the **Paper** colour scheme in light and dark. Layout families named below: **Studio** (icon rail, card or grid content, right inspector) and **Paper** (left tool tray, central page on a "desk", filmstrip, floating action pill). Where this section departs from a mockup, it says so and why.

### 4.1 Design system

**Colour tokens** (QML singleton `Theme`; dark values apply when the theme resolves to dark):

| Token | Role | Light | Dark |
|---|---|---|---|
| `bg` | Window background | `#F4F1EA` | `#1B1A18` |
| `surface` | Rails, trays, inspector, cards | `#FBFAF6` | `#232220` |
| `panel2` | Wells, inactive segments, list rows | `#EEEAE1` | `#2B2A27` |
| `sheet` | Dialog sheets | `#FFFFFF` | `#2C2B28` |
| `desk` | Area behind the page | `#E9E4D9` | `#141311` |
| `ink` | Primary text, primary button fill | `#1D1C1A` | `#EDE9E0` |
| `ink2` | Secondary text | `#5A564E` | `#ADA79B` |
| `rule` | Borders, dividers | `#DDD7CB` | `#3B3934` |
| `accent` | Selection, focus, progress | `#2B4C9B` | `#A9BDF2` |
| `accentSoft` | Selected row/rail item fill | `#E2E7F3` | `#2B3350` |
| `onAccent` | Text on accent | `#FFFFFF` | `#14182A` |
| `highlight` | Search-hit mark | `#F5E27A` | `#6A5B14` |
| `ok` / `err` | Status | `#2E6B3A` / `#A3332B` | `#8FD19E` / `#F0A08F` |

Document pages always render on white paper in both themes; only the chrome follows the theme. The search backdrop uses `#1D1C1A` at 35 % opacity in both themes.

**Typography.** UI text is IBM Plex Sans, 14 px base, weights 400/500/600. Source Serif 4 (weight 600) for screen titles, breadcrumbs, document titles and card titles. Section labels: 11 px, 600, uppercase, letter-spacing 0.08 em, `ink2`. Numeric fields use tabular figures. Both families ship in the packages under OFL 1.1 (§17). Typed text on pages follows §8.9, not these UI sizes.

**Icons.** Lucide (ISC licence), 18 px, stroke width 1.75, round caps and joins, inheriting the text colour. The app mark is a page outline with a folded corner and an accent-coloured ink stroke.

**Shape and spacing.** Controls 40-42 px high; corner radius 10 px (controls), 12-14 px (cards, rail items), 999 px (pills and chips). Focus ring 2 px `accent`, 2 px offset, on keyboard focus only.

**Motion.** Panel collapse 160 ms OutCubic; filmstrip and list changes 120 ms; the search palette has its own specification (§4.6.1). When the system animation speed is "instant" (Plasma) or reduced motion is requested, every animation becomes an opacity fade or no animation.

**Responsiveness.** Minimum window 840×800. Below 1100 px width the editor inspector starts collapsed; below 960 px the tool tray starts as the slim rail. Collapse states the user sets explicitly are persisted per window and override these defaults.

### 4.2 Windows and shell

| Window | Content | Notes |
|---|---|---|
| Main | Library, Settings, first-run | One per installation |
| Document | Editor and Transcription for one document | One window per document (LIB-13). Opening an already open document focuses its window |
| Dialogs | Naming, Move (folder picker), Export, Password, Confirmations, Backup, Repair | Modal to their window; sheets use `sheet` |

Status notifications are toasts at the bottom centre of the active window: 4 s by default, persistent for errors and for conflict notices, at most one action button (Undo, Re-apply, Retry, Details).

### 4.3 Library (Studio layout, Paper colours)

**Layout, left to right:**

1. **Icon rail**, 76 px, `surface`, right border. App mark at the top. Items (60 px wide, icon above an 11 px label): **Files, Favorites, Tags, Trash**. A spacer, then **Settings** and the **sync indicator**: a 28 px ring showing upload progress with an "n/m" label. Active item: `accentSoft` fill, `accent` text, weight 600.
2. **Content column**:
   - Header row: breadcrumb in Source Serif 4 22 px ("Library / folder / …", ancestors in `ink2` and clickable). A **search pill** (max 520 px, `surface`, placeholder "Search or jump to a document…", a `Ctrl K` key cap) opens the palette. A **split primary button**: "New notebook" plus a chevron menu (New folder, Add quick sheet, Upload PDF, EPUB or RMDOC…).
   - Filter row: chips All / Notebooks / PDF / EPUB / Folders with counts (pressed chip = `ink` fill, `bg` text). Right-aligned: Sort select (all LIB-10 keys plus an ascending/descending toggle) and a Grid/List segmented toggle.
   - **Grid:** cards min 190 px wide, 14 px gap. Each card: a 168 px well holding a 3:4 white thumbnail (folders show a large folder icon in `accent`), the title in Source Serif 4 15 px/600, and a meta line with a kind badge (NOTEBOOK / PDF / EPUB / FOLDER, 10 px caps on `panel2`) plus page count and date, or "n items" for folders, or reading progress for EPUBs. Favourites show a filled star top-right. Selected cards get a 2 px `accent` outline and a check badge top-left.
   - **List** columns: name, kind, pages, modified, size, tags.
3. **Inspector**, about 300 px, `surface`, left border:
   - **Selection:** "Selection" label, the count in Source Serif 21 px ("2 documents"), a Clear selection button, and a list of the selected items with kind and page count.
   - **Actions** (2-column grid): Move…, Rename (single selection only), Favorite, Export…, and full-width **Move to Trash** in `err`. In Trash: Restore, Delete permanently, Empty Trash.
   - **Tags:** chips for tags on all selected items (`accentSoft`). Tags on only some items show dashed with "· k of n". An "Add a tag" field with completion.
   - **Sync card** (bottom, `panel2`): server name and kind ("rmfakecloud · LAN" or "reMarkable cloud"), per-document upload progress bars, "n more queued · last full sync HH:MM", and a dashed drop zone "Drop PDF, EPUB or RMDOC files to upload".
   - With nothing selected the inspector shows the current folder (item counts, total size, tags in use) and the sync card.

**States:**

| State | Presentation |
|---|---|
| First sync in progress | Skeleton cards; sync card shows "Fetching library: n of m documents" |
| Empty account | Centre message "No documents yet. Has your tablet synced to this server?" with a link to the pairing details (ACC-03) |
| Empty folder / view | Per-view empty text (Favorites: "Star documents to find them here"; Trash: "Trash is empty") |
| Offline | Thin bar under the header: "No connection to the sync server · showing your cached library · n changes waiting". Rail ring shows an offline glyph |
| Read-only server state | If the token lacks a sync 1.5 scope: banner "This account uses sync 1.0, which Paperline does not support" with the fix (R2 S15) |
| Document errors | Per-card badges: download failed (retry), quarantined ("This document could not be read; it is left unchanged"), newer format ("Update Paperline to view"), archived |
| Pending changes | Small dot badge on cards with uncommitted edits; tooltip with the count |
| Drag over window | Full-content overlay "Drop to upload to <folder>"; over a folder card "Drop into <folder>" |
| Edit class disabled | Organise actions disabled with tooltip "Library changes are disabled until validated with a tablet (§7.4)" |

### 4.4 Editor (Paper layout with the Studio inspector)

Layout from top: **header**, then a row of **left tool tray**, **page column** (canvas over filmstrip) and **right inspector**.

#### 4.4.1 Header

Left: a Back button labelled with the parent folder, the document title (Source Serif 4 20 px/600) and a status string "Page x of y · <sync state>". Centre: Undo and Redo. Right: a zoom group (Zoom out, percentage, Zoom in, then "Fit page" with a menu for Fit width / Fit height), a **Transcribe page** button, and an Export icon button.

| Sync state string | Meaning |
|---|---|
| Saved | Every edit is committed and verified on the server |
| Saving… | A commit is in progress |
| n changes pending | Journaled locally, not yet committed |
| Offline · n pending | No server connection |
| Conflict | A rebase needs a decision (clicking opens the notice) |
| Read-only | No edit class applies to this document, or the page uses a newer format version |

#### 4.4.2 Left tool tray (expanded, about 248 px)

Top line: "TOOL" label plus the current tool name, and a collapse button (Ctrl+\\).

| Group | Controls |
|---|---|
| Tool row (6) | Select (V), Text (T), Draw (P), Eraser (E), Area erase (Shift+E), Insert image (Ctrl+Shift+I) |
| Pen (4-column tiles) | Ballpoint, Fineliner, Marker, Pencil, Mechanical pencil, Highlighter, Calligraphy, Paintbrush, **Shader**. The mockup shows eight tiles; Shader is added because DRAW-01 requires every tablet pen |
| Colour | Swatches of the tablet palette, plus the highlighter colours when Highlighter or Shader is active. The mockup's eight swatches are illustrative; the shipped set is the one the format can store (§8.5) |
| Width | Fine / Medium / Thick dots and a Pressure toggle (`accent` when on). The label reads e.g. "Medium · pressure on" |
| Layout | Snap (magnet), Show grid, Show guides, Show rulers |

**Collapsed: slim rail (68 px).** An expand button (Ctrl+\\), then the six tools as icons, the current colour as a ringed 22 px swatch, the width dot, and the four layout toggles, separated by short rules. Clicking the swatch or width dot opens a popover with the full colour or width group.

#### 4.4.3 Page canvas

A single page centred on the `desk` background with 28/24 px padding: white sheet, 1 px plus soft drop shadow, aspect from the page's paper size. The canvas is one custom C++ item, `PageCanvas` (§5.4). It renders the PDF background or template, highlights, ink layers, typed text and overlays: selection box with corner handles (8 px white squares with an `accent` border), lasso path, snap lines, grid, guides and rulers (rulers along the top and left edges of the canvas viewport, in mm).

The mouse wheel scrolls within a zoomed page and flips pages at the edge; Ctrl+wheel zooms about the pointer; pinch zooms on touchpads; a graphics tablet draws with pressure and tilt.

**Action pill.** A floating toolbar centred 56 px above the selection, `ink` background, 12 px radius. It holds a primary **Transcribe** button (light segment), a divider, then **Group**, **Rotate 90°**, **Duplicate** and **Delete**. Hidden while dragging. For a text-caret selection the pill shows Cut, Copy, Paste and the paragraph-style menu instead.

#### 4.4.4 Filmstrip

A bottom bar, `surface`, top border. Left: a horizontally scrolling strip of 48×64 page thumbnails with numbers below; the current page has a 2 px `accent` ring and a bold `accent` number. Right: page actions Add page after, Duplicate page, Move page earlier, Move page later, Delete page, and a template select ("Template: PDF page" for PDF/EPUB-backed pages, otherwise the template names in §8.8).

Thumbnails support drag-reorder, Shift/Ctrl multi-select, and a context menu (Cut, Copy, Paste, Tag page, Export pages, Delete). An expand control turns the strip into the full page-overview grid (VIEW-06).

#### 4.4.5 Inspector (right, about 300 px)

Header: a collapse button (Ctrl+Shift+\\) and a segmented tab bar **Design / Page / Info**.

**Design tab:**

| Section | Controls | Behaviour |
|---|---|---|
| Selection | Count ("3 items"); numeric fields X, Y, W, H (mm, from the page's top-left), R (degrees), O (%) | Editing a field applies a transform to the selection (§7.2 W12). Strokes store no rotation, so R reads 0° after each commit. **O** is editable only for strokes that can carry ARGB alpha (Highlighter, Shader) and is disabled elsewhere with "The tablet format has no per-stroke opacity" (§20 Q16) |
| Arrange | 8 buttons: align left / horizontal centres / right, align top / middles / bottom, distribute horizontally / vertically | Relative to the selection bounds; with one item, relative to the page |
| Text | Paragraph-style select, B, I, bulleted list, numbered list, align left / centre / right | The mockup shows a font-family select with a point size. The format stores paragraph styles and inline bold/italic only (R3 §2.4), so Paperline shows a **style** select whose read-only caption is the resolved font and size (e.g. "Body · IBM Plex Sans 32 px"). The Monospace option is dropped: there is no monospace typed-text style (R5 §0). Centre and right alignment have no format representation [?] and are disabled pending §20 Q15 |
| Layers | "+" (add layer, limit 5), then one row per layer: name (double-click to rename), item count, and an eye (visibility) or lock button. Current layer highlighted with `accentSoft` and an `accent` inset ring. Context menu: Rename, Move up, Move down, Merge down, Delete | Rows: real layers from the page file; **Typed text**, **Highlights**, and **Template** or **PDF page** as pseudo-rows. Layer visibility and the template/PDF rows write format fields (TreeNode visible; SceneInfo fields 2/3 [I]). Typed-text and highlight visibility and every **lock** are view-local and never synced, because the format has no such fields |

**Page tab** (not drawn in the mockup; specified here): page number and short id; template select (note pages); paper size (read-only); background visibility; page tags; transcription status ("Transcribed <date> with <model>", "Not transcribed", or "Changed since transcription"); Duplicate, Delete, Export page.

**Info tab** (not drawn in the mockup; specified here): kind, live/total pages, created, modified, last opened, size, location path, tags, favourite, sync state with pending-change count, server, content format version, and an "Approximate text layout" note when the document has typed text (§8.9).

**Collapsed inspector:** a 14 px edge strip on the right edge with a centred expand chevron; clicking the strip or Ctrl+Shift+\\ expands it.

#### 4.4.6 Panel states

| State | Left | Right | How |
|---|---|---|---|
| Default | Tray | Inspector | |
| Rail | Slim rail | Inspector | Ctrl+\\ |
| No inspector | Tray or rail | Edge strip | Ctrl+Shift+\\ |
| Focus | Slim rail | Edge strip | Both collapsed, or Ctrl+Alt+\\ (proposed, §20 Q30), which toggles back to the previous state |

#### 4.4.7 Editor states

| State | Presentation |
|---|---|
| Downloading payload | Page placeholder with a progress ring; filmstrip thumbnails fill in as pages arrive |
| Page render error | That page shows "This page could not be rendered" and the reason; other pages are unaffected (§13) |
| Newer page format | Page renders if parseable; header "Read-only"; tools disabled with "This page was written by newer tablet software" |
| Edit class disabled | The affected tools are disabled with a tooltip naming the class and linking to §7.4's validation status |
| EPUB not yet paginated | "Open this book on your tablet once so it can lay out the pages" with title and author (§8.7) |
| Typed text on a PDF page | Text tool disabled on PDF/EPUB-backed pages with "Add a note page to type" (the tablet's rule, R1 §4). The mockup shows a text box on a PDF page; Paperline follows the tablet (§20 Q19) |
| Conflict notice | Persistent toast "The tablet changed <what>. Your change was not applied." with Re-apply and Details |

### 4.5 Transcription (Paper layout)

Header: Back (folder), document title, "Page x of y", and **Close transcription** on the right.

Body, two columns:

- **Left:** the page on the desk, with the region being transcribed outlined and the label "Selection sent".
- **Right panel**, `surface`:
  - Title "Transcription" (Source Serif) and a scope segmented control: **Selection** / **Page n** / **Whole notebook**.
  - "Handwriting" figure: a crop of exactly what is sent.
  - Editable textarea "Recognised text — edit before you insert it", in the UI font, holding Markdown-like plain text (§9.4).
  - Metadata row: **Model** (model name · provider), **Cost** (this request), **Time**, and **<Provider> this month** (spent of cap).
  - Actions: **Insert as typed text on page** (`text` class; note pages only, otherwise "Add as new page"), **Copy**, **Export Markdown**, **Re-run with <stronger model>**.
  - **In progress** list: one row per job with a spinner, a title ("Page 5 · whole page", "<notebook> · n pages"), a status line ("Reading handwriting with <model>…", "Queued · <provider> · <model> · $0.00 (local)"), skeleton lines while running, and Cancel (running) or Remove (queued).

| State | Presentation |
|---|---|
| No selection | Scope defaults to Page; the Selection segment is disabled until a region is selected |
| No provider configured | "Set up a provider in Settings → AI providers" with a button |
| First use of a cloud provider | Consent sheet (§9.7) before the first request |
| Whole notebook | Confirmation with page count, cached pages skipped, estimated cost and the remaining cap |
| Cached result | "From cache · <date> · <model>" and Re-run |
| Running / queued | As above; Cancel aborts the HTTP request, and no cost is recorded unless the provider reported usage |
| Error | Provider message mapped per §9.8 (key rejected, rate limited, cap reached, model unavailable, malformed output) with Retry and Change model |
| Cap reached | "Monthly cap for <provider> reached ($x of $y)"; queued jobs for that provider pause |

### 4.6 Search palette (Ctrl+K) and in-document find

The palette is a modal dialog over a dimmed, blurred window: up to 1000 px wide, 18 px radius, `bg` fill, 1 px `rule` border and a soft shadow, anchored near the top centre.

- **Query row:** search icon, a search field, and an Esc key cap that closes the palette.
- **Source tabs** with counts: **All**, **Names**, **Typed text**, **PDF and EPUB**, **Handwriting** (transcriptions).
- **Filter buttons:** Type, Folder, Tag, Date (each "Any" by default). The query also accepts inline filters (§10.4).
- **Body, two panes:**
  - **Results**, grouped by source under small headings. Each row: source icon, title (Source Serif, bold), location ("Notebook", "p. 4", "ch. 7"), and a snippet with the hit in `highlight`. The active row has `accentSoft` fill with an `accent` inset ring.
  - **Preview**: a render of the hit page with hit quads highlighted, the title, a "<source> · page x of y · <folder>" line, and "Open at page x ↵".
- **Footer hints:** "↑ ↓ move", "↵ open", "Tab next source", "Type filters too: in:<folder> tag:<tag>", and right-aligned "Handwriting is searched on transcribed pages only (n pages pending)".

States: empty query (recent documents and recent searches), no results ("No matches. Try another source or fewer filters"), indexing ("Indexing n documents…" with partial results), offline (works: the index is local).

#### 4.6.1 Open animation (Qt Quick)

| Element | Animation |
|---|---|
| Backdrop | A `#1D1C1A` layer, opacity 0 → 0.35, plus background blur 0 → 4 px, 180 ms, `Easing.OutCubic` |
| Palette opacity | 0 → 1, 120 ms, linear |
| Palette position | y +8 px → 0, 320 ms, `Easing.BezierSpline` `[0.34, 1.56, 0.64, 1, 1, 1]` (CSS `cubic-bezier(.34,1.56,.64,1)`) |
| Palette scale | 0.94 → 1.02 in 200 ms (`Easing.OutCubic`), then 1.02 → 1.00 in 120 ms (`Easing.InOutQuad`); transform origin top centre. Two segments, because a single tween on that bezier peaks near 1.006, not 1.02 |
| Close | Palette and backdrop fade out together, 120 ms, no scale |
| Reduced motion | Opacity fades only |

All animations start together. The blur is a `MultiEffect` on a layer of the window content and must stay inside the frame budget (§14); if it does not, blur is dropped before any other part of the animation.

#### 4.6.2 In-document find (Ctrl+F in a document)

A find bar under the editor header: query field, "Page only" toggle, previous/next (Shift+Return / Return), "n of m", and "Searching page x of y" while scanning. Hits are highlighted on the canvas. Esc closes it.

### 4.7 Settings (Studio card layout)

The icon rail stays on the left with Settings active. Header: "Settings" (Source Serif) and a "Find a setting" field that filters cards and rows. Cards (`surface`, 16 px radius, 20 px padding) sit in a responsive grid whose columns are at least 520 px wide.

**Account & sync**
- Server type segmented: Self-hosted / Official reMarkable cloud.
- Server URL (self-hosted). A plain `http://` URL shows the warning "Tokens and documents travel unencrypted". Advanced disclosure: custom CA certificate (with fingerprint), root write schema (default v3 on rmfakecloud, v4 on the official cloud, §6.3.1).
- Status row: green dot, **Connected**, "rmfakecloud · last sync HH:MM", **Sync now**.
- Paired account row: account name, "paired · seen HH:MM", **Unpair**.
- "Pair with a one-time code": eight single-character boxes with a gap after the fourth, then **Pair**; hint "Create the 8-character code on your sync server's device page" (official: link to the code page). Paste fills all boxes; input is lowercased.
- "Sync every" select (5 minutes / 15 minutes / Manual only) and an "At startup" checkbox.
- **Verify library** (ACC-07).

**Tablet connection**
- Explainer: "Reached over Wi-Fi for tablet backups, and to reconnect the tablet to your sync server after a tablet software update."
- Tablet address field (placeholder "IP or hostname · leave empty to discover") and **Discover** (a spinner and "Discovering" while running).
- Status block:
  - Found: "Found <model> at <address>".
  - Searching: "Searching: sync server, then the local network…".
  - Not found: guidance text.
  - Two rows: "Found by" (Reported by your sync server / Local network scan / Entered manually) and "SSH" (reachable / waiting / not checked / authentication needed).
- SSH password field (write-only, stored in the keyring), host-key fingerprint with **Forget host key**, backup destination folder, "New notebook page size" (SET-03).
- Buttons: **Back up tablet**, **Reconnect to sync server** (both disabled without a reachable tablet).

**AI providers**
- Header note on the right: "Keys are stored in <backend>". The backend name comes from the Secret Service owner, e.g. "KWallet".
- **Default transcription model** and **Stronger model for re-runs** selects, listing vision-capable models only ("Pickers list vision-capable models only").
- Transcription language hint and "Include page background" (off by default, §9.3).
- Provider table, columns Provider / Key or endpoint / Status / Monthly cap / Test, one row each:

| Provider | Kind | Key or endpoint | Cap |
|---|---|---|---|
| Anthropic | CLOUD | key | yes |
| OpenAI | CLOUD | key | yes |
| Google (Gemini) | CLOUD | key | yes |
| OpenRouter | CLOUD | key | yes |
| Ollama (local) | LOCAL | base URL | "Local · $0.00" |
| OpenAI-compatible endpoint | LOCAL (e.g. llama.cpp, LM Studio) | base URL + optional key | "Local · $0.00" |

Key fields are **write-only**: once stored they show "Stored in KWallet" with Replace and Remove, never the key or a masked copy of it. Status values: "Not set up", "Key works · n vision models", "Key rejected (401)", "Reachable · n vision models", "Unreachable", "Not tested". Caps show "spent this month" under the field. **Test** is disabled without a key or URL.

**Appearance:** Theme as three preview tiles with radios: Light, Dark, Match system. Language (SET-02).

**Keyboard shortcuts:** a two-column list of action and key cap; clicking a row captures a new binding; conflicts are shown inline; **Reset all**.

**Footer row** (not a card): About (version, commit, licences, source link), Help, What's new.

There is **no Performance section**: thread counts, memory and cache budgets are automatic (§5.5, §8.3).

### 4.8 First-run pairing (Studio cards)

A centred card on `bg` (`surface` fill, 16 px radius, minimum height 420 px), with a 5-segment progress bar and a "STEP n OF 4 · <NAME>" eyebrow on steps 2-5.

| Step | Content | Primary / secondary | Errors |
|---|---|---|---|
| 1 Welcome | App mark, "Paperline", tagline "Notebooks, PDFs and EPUBs from your tablet, editable and searchable on your Linux desktop.", footer "Open source · AGPL-3.0" | Set up ↵ | |
| 2 Server | Segmented Self-hosted / Official cloud; URL field (self-hosted); live probe status "Server answered: rmfakecloud" | Continue ↵ / Back | Unreachable; TLS untrusted (show fingerprint, offer to trust the CA); not an rmfakecloud (probe failed); plain-http warning |
| 3 One-time code | "Enter the 8-character code", hint "Create it on your sync server's device page. It works once." Eight boxes, auto-advance, paste | Pair ↵ (enabled at 8 characters) / Back | "Code not accepted. Codes expire after 5 minutes and work once" (rmfakecloud 400); sync 1.0 account (R2 S15) |
| 4 Find my tablet (optional) | Explainer as in Settings; address field; Discover; status block with Found by / SSH. Searching state disables Continue | Continue ↵ / Skip for now | Not found: "Wake the tablet and check it is on the same Wi-Fi, or enter its address." |
| 5 Paired | "Paired with <account>" and a checklist: server connected; "First sync n of m documents"; tablet over Wi-Fi ("<address> · SSH reachable" or "not found, set it later in Settings") | Open library ↵ | |

### 4.9 Dialogs

| Dialog | Content |
|---|---|
| Naming | Name field; for notebooks also cover choice and page size |
| Move | Folder tree with search; disabled targets (self, descendants, Trash) explained |
| Export | Format PDF / PNG / SVG / RMDOC; scope (document or selected pages); destination; "Keep password protection"; PNG DPI (default 226) |
| Password | "Enter password to open <document>" |
| Confirm purge | Item count and "deleted permanently across all your synced devices" |
| AI consent | First request to each cloud provider (§9.7) |
| Tablet backup | Destination, size estimate, progress, verification result |
| Tablet repair | The change plan, a backup step, and a typed confirmation (§11.5) |
| What's new | Bundled release notes |

### 4.10 Keyboard shortcuts

The official map (R1 §15) is kept in full; Paperline additions are marked **+**. Every binding is rebindable (SET-07). Single-letter tool keys are inactive while a text caret or text field has focus.

| Keys | Action | Scope |
|---|---|---|
| Ctrl+N | New notebook | Library |
| Ctrl+Shift+N | New folder | Library |
| Ctrl+O | Add quick sheet | Global |
| Ctrl+I | Import (library) / Italic (document), resolved by context | Both |
| Ctrl+E | Export… | Both |
| Ctrl+Shift+E | Export as rM file (`.rmdoc`) | Both |
| Ctrl+Shift+M | Move | Library |
| Ctrl+X / Ctrl+C / Ctrl+V | Cut / copy / paste (documents, pages, text, selections) | Both |
| Ctrl+Shift+V | Paste without formatting | Document |
| Ctrl+Z | Undo | Both |
| Ctrl+Y, Ctrl+Shift+Z | Redo (both bindings) | Both |
| Ctrl+A | Select all | Both |
| Delete / Backspace | Delete selection (library: move to Trash) | Both |
| Ctrl+F | Library: palette scoped to Names; document: find bar | Both |
| Return / Shift+Return | Next / previous hit | Find |
| Ctrl++ / Ctrl+− / Ctrl+0 | Zoom in / out / reset (document or library grid) | Both |
| F11 | Fullscreen | Both |
| PgUp / PgDn, Home / End | Page navigation | Document |
| Arrow keys | Page navigation; nudge a selection (1 mm, Shift 10 mm) | Document |
| Ctrl+W / Esc | Close window or document / leave the current mode | Both |
| Ctrl+B | Bold | Document |
| Ctrl+1 … Ctrl+7 | Title, Subheading, Subheading 2, Body, Bullets, Numbered, Checkboxes | Document |
| **+** Ctrl+K | Search palette | Global |
| **+** V / T / P / E / Shift+E | Select / Text / Draw / Eraser / Area erase | Document |
| **+** Ctrl+Shift+I | Insert image | Document |
| **+** Ctrl+T | Transcribe selection (page when nothing is selected) | Document |
| **+** Ctrl+\\ | Toggle tool tray ↔ slim rail | Document |
| **+** Ctrl+Shift+\\ | Toggle inspector ↔ edge strip | Document |
| **+** Ctrl+Alt+\\ | Toggle focus state (proposed) | Document |
| **+** Ctrl+G / Ctrl+Shift+G | Group / ungroup | Document |
| **+** F2 | Rename (library; KDE convention) | Library |
| **+** Alt (hold) | Suspend snapping | Document |

### 4.11 Accessibility

- Every interactive QML element sets `Accessible.name` and role. Icon-only buttons carry the tooltip text as their name; key caps are exposed as shortcut descriptions.
- Tab order follows visual order: rail → header → content → inspector. The palette traps focus while open.
- Text contrast meets WCAG AA in both themes, checked in CI by a token contrast test over every text/background pair the screens use (§15).
- The canvas exposes the page as one accessible image with a text alternative: page number, typed text, and transcription when present.

---

## 5. Architecture

### 5.1 Layers

```
┌────────────────────────── Qt 6 Quick UI (C++/QML) ───────────────────────────┐
│ QML screens: Library, Editor, Transcription, SearchPalette, Settings, FirstRun │
│ PageCanvas (C++ QQuickItem): scene-graph ink geometry, tile textures, input   │
└───────────────▲───────────────────────────────────┬──────────────────────────┘
                │ snapshots (arc-swap), one queued   │ O(1) calls: enqueue intent,
                │ update per frame                   │ request tiles, query
┌───────────────┴───────────────────────────────────▼──────────────────────────┐
│ pl-bridge (cxx-qt QObjects, list models, PageCanvas backend)                   │
├──────────┬──────────┬──────────┬──────────┬──────────┬──────────┬────────────┤
│ pl-model │ pl-render│ pl-search│ pl-ai    │ pl-device│ pl-sync  │ pl-secrets │
├──────────┴──────────┴────┬─────┴──────────┴──────────┴────┬─────┴────────────┤
│ pl-format (lossless .rm v6, .content, .metadata, indexes, │ pl-store (blob    │
│ .rmdoc, .template)                                        │ cache, catalogue, │
│                                                           │ journal)          │
└───────────────────────────────────────────────────────────┴──────────────────┘
```

Build: a Cargo workspace (crates below) compiled through Corrosion into the CMake project, which also builds the C++ item, the QML module and shaders (`qt_add_shaders` producing `.qsb`). Rust ↔ C++ crosses only `pl-bridge`.

### 5.2 Crates

| Crate | Responsibility | Depends on | Key external crates |
|---|---|---|---|
| `pl-format` | Lossless reader/writer for `.rm` v6, `.content`, `.metadata`, doc and root indexes (v3/v4), `.rmdoc`, Methods `.template` with a sandboxed expression evaluator. Append-only edit application. Pure, no I/O | — | `serde_json` (`preserve_order`), `sha2`, `crc32c`, `zip` |
| `pl-sync` | Auth, blob transfer with verification, root CAS commit loop, mirror, notifications; rmfakecloud and official cloud | `pl-format`, `pl-store`, `pl-secrets` | `reqwest` (rustls), `tokio`, `tokio-tungstenite` |
| `pl-store` | Content-addressed blob cache, SQLite catalogue, durable journal of pending edits and the commit log | `pl-format` | `rusqlite` (bundled SQLite with FTS5) |
| `pl-render` | MuPDF worker pool, tile rendering, byte-budgeted caches, ink tessellation into GPU vertex buffers, pen models, templates, export | `pl-format` | `mupdf` (git-pinned), `lyon_tessellation`, `quick_cache`, `rayon` |
| `pl-model` | Editor model: items, selection, transforms, align/distribute/snap, layers, pages, undo/redo; turns user actions into intents | `pl-format` | `rstar` |
| `pl-ai` | Vision providers, prompt and output contract, result cache, cost ledger, caps | `pl-store`, `pl-secrets` | `reqwest`, `serde` |
| `pl-search` | SQLite FTS5 index over names, typed text, PDF/EPUB text, transcriptions | `pl-store` | `rusqlite` |
| `pl-device` | Tablet discovery, SSH sessions (Rust), backup, proxy repair; enforces backup-before-write | `pl-secrets`, `pl-store` | `russh`, `russh-sftp` |
| `pl-secrets` | Secret Service client; zeroising secret types | — | `zbus` (Secret Service API), `zeroize` |
| `pl-bridge` | cxx-qt QObjects, models, threading glue, coalesced GUI updates | all | `cxx-qt`, `arc-swap`, `crossbeam-channel` |
| `pl-bench` | `bench!` macro emitting divan and gungraun benchmarks from one definition (§16) | — | `divan`, `gungraun` |

Licences of every dependency must pass the cargo-deny allow-list (§16.3). MuPDF and mupdf-rs are AGPL-3.0-or-later, compatible with Paperline (R4 §1.6).

### 5.3 Key types and interfaces

The signatures below are normative for shape and ownership; names may change in review. Errors are per-crate `thiserror` enums; nothing in the core panics on untrusted input.

**`pl-format`**

```rust
pub struct CrdtId { pub author: u8, pub counter: u64 }          // 0:0 = null
pub struct Lww<T> { pub ts: CrdtId, pub value: T }

pub struct RmFile { header: [u8; 43], blocks: Vec<Block> }      // lossless container
pub struct Block { header: BlockHeader, raw: Bytes, view: Option<BlockView>, dirty: bool }
pub enum BlockView { AuthorIds(AuthorIds), Migration(..), PageInfo(..), SceneInfo(..),
                     SceneTree(..), TreeNode(..), RootText(RootText), GroupItem(..),
                     Line(LineItem), Glyph(GlyphRange), Tombstone(..), ImageInfo(..), Image(..),
                     Unknown }                                   // unknown => verbatim passthrough
impl RmFile {
    pub fn parse(bytes: &[u8]) -> Result<RmFile, FormatError>;
    pub fn encode(&self) -> Vec<u8>;                             // unmodified blocks byte-identical
    pub fn scene(&self) -> SceneView<'_>;                        // ordered tree, deleted runs expanded
    pub fn clock(&self) -> u64;                                  // max counter incl. implicit run ids (§7.2 W7)
    pub fn author_index(&self, author: Uuid) -> Option<u8>;
}
pub struct RmEditor<'f> { /* allocates ids from file.clock(), registers author */ }
impl RmEditor<'_> {
    pub fn add_line(&mut self, layer: CrdtId, line: NewLine) -> CrdtId;
    pub fn tombstone(&mut self, item: CrdtId);
    pub fn replace_moved(&mut self, item: CrdtId, transformed: NewLine) -> CrdtId; // sets move_id
    pub fn insert_text(&mut self, after: CharRef, text: &str) -> CrdtId;
    pub fn delete_text(&mut self, range: CharRange);
    pub fn set_paragraph_style(&mut self, para: CrdtId, style: ParagraphStyle);
    pub fn add_layer(&mut self, label: &str) -> CrdtId;
    pub fn set_layer_visible(&mut self, layer: CrdtId, visible: bool);
    pub fn finish(self) -> RmFile;
}

pub struct Content(serde_json::Value);                           // untyped, order-preserving
impl Content {
    pub fn pages(&self) -> Vec<PageEntry>;                       // live pages sorted by (idx, id)
    pub fn set_page_lww(&mut self, page: Uuid, field: PageField, value: Value, author: u8);
    pub fn insert_page(&mut self, after: Option<Uuid>, template: &str, author: u8) -> Uuid;
}
pub struct IdxKey(String);                                       // fractional order key a-z
impl IdxKey { pub fn between(lo: Option<&IdxKey>, hi: Option<&IdxKey>) -> IdxKey; }
pub struct Metadata(serde_json::Value);

pub enum Schema { V3, V4 }
pub struct Index { schema: Schema, lines: Vec<IndexLine> }       // raw lines kept for passthrough
impl Index {
    pub fn parse(bytes: &[u8]) -> Result<Index, FormatError>;   // schema from the first line
    pub fn serialize(&self, schema: Schema) -> Vec<u8>;         // ordinal sort, trailing \n
    pub fn name(&self, schema: Schema) -> Hash;                  // v3 hash-of-hashes, v4 sha256(bytes)
}
```

**`pl-sync`**

```rust
pub enum ServerKind { RmFakeCloud { base: Url }, Official { auth: Url, sync: Url } }
pub struct RootPointer { pub hash: Option<Hash>, pub generation: i64, pub schema: u8 }
pub enum TreeOp {
    InsertDoc { id: Uuid, index: StagedIndex },                 // precondition: id absent
    ReplaceDoc { id: Uuid, base: Hash, index: StagedIndex },    // precondition: line hash == base
    PurgeDoc { id: Uuid, base: Hash },
}
pub trait Transport: Send + Sync {                               // real HTTP or test double
    async fn get_root(&self) -> Result<RootPointer, SyncError>;
    async fn put_root(&self, hash: &Hash, gen: i64) -> Result<CasOutcome, SyncError>;
    async fn get_blob(&self, hash: &Hash, rm_filename: &str) -> Result<VerifiedBlob, SyncError>;
    async fn put_blob(&self, hash: &Hash, rm_filename: &str, bytes: Bytes) -> Result<(), SyncError>;
}
pub enum CasOutcome { Committed { generation: i64 }, Conflict, Indeterminate }
pub struct Committer<T: Transport> { .. }
impl<T: Transport> Committer<T> {
    pub async fn stage(&self, blobs: Vec<StagedBlob>) -> Result<Vec<VerifiedHash>, SyncError>;
    pub async fn commit(&self, ops: Vec<TreeOp>, rebase: &dyn Rebase) -> Result<CommitReceipt, CommitError>;
}
pub trait Rebase { fn rebase(&self, op: &TreeOp, current: &DocState) -> RebaseOutcome; }
pub struct Mirror { .. }                                          // poll(), on_notification()
pub enum SyncEvent { RemoteChanged, Committed(CommitReceipt), Offline, AuthNeeded, Conflict(ConflictNotice) }
```

**`pl-store`**

```rust
pub struct BlobCache;   // get(&Hash) -> Option<Mmap>; put(bytes) -> Hash (temp file + fsync + rename)
pub struct Outbox;      // staged blobs not yet confirmed on the server (data dir, never evicted)
pub struct Catalogue;   // documents, pages, tags, sync state, transcriptions, cost ledger
pub struct Journal;     // durable intents and commit log
pub struct PendingEdit { pub id: EditId, pub doc: Uuid, pub base_doc_hash: Hash,
                         pub intents: Vec<Intent>, pub state: EditState }
pub enum EditState { Pending, Staged { blobs: Vec<Hash> }, Committing { expect_root: Hash },
                     Committed { generation: i64 }, Superseded, Failed(String) }
pub struct StoreHandle;  // owns the single writer thread; hands out reader connections
```

**`pl-model`**

```rust
pub enum Intent {                         // what the journal stores (§6.3)
    AddStroke { page: Uuid, layer: LayerRef, tool: Tool, color: Color, points: Vec<Point> },
    DeleteItems { page: Uuid, items: Vec<CrdtId> },
    TransformItems { page: Uuid, items: Vec<CrdtId>, affine: Affine2 },
    InsertText { page: Uuid, after: CharRef, text: String, style: Option<ParagraphStyle> },
    DeleteText { page: Uuid, range: CharRange },
    SetStyle { page: Uuid, para: CharRef, style: ParagraphStyle },
    Layer(LayerOp), Page(PageOp), Image(ImageOp), Group(GroupOp),
    Meta(MetaOp),                          // rename, move, pin, tags, trash, restore, purge, create
}
pub struct DocumentModel { pub pages: Vec<PageModel>, pub selection: Selection, undo: UndoStack }
pub struct Selection { pub items: Vec<ItemRef>, pub bounds: Rect, pub pending: Affine2 }
pub fn align(sel: &Selection, edge: AlignEdge) -> Affine2Map;
pub fn distribute(sel: &Selection, axis: Axis) -> Affine2Map;
pub fn snap(candidate: Rect, targets: &SnapTargets, tol_px: f32, zoom: f32) -> SnapResult;
pub trait Command { fn apply(&self, m: &mut DocumentModel) -> Vec<Intent>; fn invert(&self) -> Box<dyn Command>; }
```

**`pl-render`**

```rust
pub struct RenderPool;   // K MuPDF workers; request(TileRequest) and text(PageRef)
pub struct TileRequest { pub doc: DocKey, pub page: u32, pub level: u8, pub tiles: Vec<(u16, u16)>,
                         pub priority: Priority, pub epoch: u64 }
pub struct TileReady { pub key: TileKey, pub buf: PooledBuffer, pub epoch: u64 }
pub trait PenModel: Send + Sync {
    fn class(&self) -> InkClass;                                 // Capsule | Translucent | Eraser
    fn emit(&self, line: &LineView, params: &PenParams, out: &mut MeshBuilder);
}
pub struct InkMesh { vertices: Vec<InkVertex>, indices: Vec<u16>, bbox: Rect, epoch: u64 } // ≤ 65,535 vertices
pub fn tessellate_page(page: &SceneView, models: &PenRegistry, tol: f32) -> Vec<InkMesh>;
pub struct Exporter;     // pdf/png/svg via MuPDF document writers
```

**`pl-ai`**

```rust
pub trait VisionProvider: Send + Sync {
    fn id(&self) -> ProviderId;
    async fn list_models(&self) -> Result<Vec<ModelInfo>, ProviderError>;   // vision-capable flagged
    async fn transcribe(&self, req: &TranscribeRequest) -> Result<ProviderReply, ProviderError>;
}
pub struct TranscribeRequest { pub images: Vec<PngImage>, pub model: ModelId, pub prompt: PromptVersion,
                               pub language_hint: Option<String>, pub max_output_tokens: u32 }
pub struct ProviderReply { pub text: String, pub usage: Usage, pub reported_cost: Option<Money> }
pub struct CacheKey { pub image_sha256: [u8; 32], pub provider: ProviderId, pub model: ModelId,
                      pub prompt: PromptVersion, pub options: u64 }
pub struct Transcription { pub blocks: Vec<TBlock>, pub uncertain: Vec<String>, pub cost: Money, pub latency: Duration }
```

**`pl-search`**

```rust
pub enum Source { Name, TypedText, DocumentText, Transcription }
pub struct SearchQuery { pub text: String, pub sources: SourceSet, pub filters: Filters, pub limit: u32 }
pub struct SearchHit { pub doc: Uuid, pub page: Option<Uuid>, pub source: Source,
                       pub snippet: Snippet, pub locator: Locator, pub score: f32 }
pub struct Indexer;      // upsert(IndexInput), remove(doc), runs on the background pool
```

**`pl-device`**

```rust
pub enum TabletAddress { Manual(HostOrIp), Discovered { addr: IpAddr, via: FoundBy } }
pub async fn discover(cfg: &DiscoveryConfig) -> DiscoveryResult;         // §11.3
pub struct SshSession;                                                    // read-only by default
pub struct BackupReceipt { manifest: Manifest, verified: bool, path: PathBuf }
pub struct UserConfirmation { token: [u8; 16], plan_hash: Hash }        // minted only by the UI flow
pub struct TabletWrite<'s> { .. }
impl<'s> TabletWrite<'s> {
    pub fn begin(session: &'s SshSession, backup: &BackupReceipt, ok: UserConfirmation)
        -> Result<Self, DeviceError>;   // refuses unless backup.verified and ok.plan_hash matches
}
```

A tablet write cannot be expressed without a verified `BackupReceipt` and a `UserConfirmation` bound to the exact plan shown to the user (§11.5).

**`pl-secrets`**

```rust
pub struct Secret(Zeroizing<Vec<u8>>);                          // no Debug/Display
pub trait SecretStore: Send + Sync {
    async fn get(&self, key: &SecretKey) -> Result<Option<Secret>, SecretError>;
    async fn set(&self, key: &SecretKey, value: Secret) -> Result<(), SecretError>;
    async fn delete(&self, key: &SecretKey) -> Result<(), SecretError>;
    fn backend_name(&self) -> &str;                              // e.g. "KWallet"
}
```

**`pl-bridge` (QObjects exposed to QML)**

| Object | Exposes |
|---|---|
| `LibraryModel` | `QAbstractListModel` over the catalogue snapshot: filter, sort, selection, actions |
| `DocumentSession` | Open document: pages, current page, sync state, undo/redo, tool state, inspector values |
| `PageCanvasBackend` | Called by `PageCanvas`: tile requests, ink meshes, hit tests, input → intents |
| `SearchModel` | Query, sources, filters, grouped results, preview |
| `TranscriptionQueue` | Jobs, states, results, costs |
| `SettingsModel` | Every setting, provider status, secret presence (never values) |
| `DeviceController` | Discovery, SSH status, backup, repair plan and apply |
| `SyncStatus` | Connection, pending count, progress, notices |

### 5.4 UI layer

- **QML** holds all screens and components in one QML module. No business logic in QML: it binds to bridge properties and calls `Q_INVOKABLE` methods that only enqueue work.
- **`PageCanvas : QQuickItem`** (C++, `ItemHasContents`):
  - **Scene graph per page:** a root `QSGTransformNode` (view transform), then:
    - (1) background: `QSGImageNode` per 512 px tile for the PDF/EPUB page or template;
    - (2) highlights: `QSGGeometryNode` with a multiply-blend material;
    - (3) one subtree per visible layer of `QSGGeometryNode`s with the capsule SDF `InkMaterial` (opaque pens) or `TranslucentInkMaterial` (highlighter, shader, pencil, brush);
    - (4) typed text;
    - (5) a selection `QSGTransformNode` that reparents the selected items' nodes during a drag;
    - (6) overlays: lasso (`DynamicPattern` line strip), handles, snap lines, grid, guides.
  - **`updatePaintNode`** only swaps `rust::Box<InkMesh>` pointers, `memcpy`s vertex and index data into `QSGGeometry`, and attaches textures. It never computes (R4 §2.3).
  - **Input:** `QTabletEvent` / `QPointerEvent` with pressure, tilt and timestamps. High-frequency event compression stays on for move and scale; full point streams are taken for drawing and lasso (§20 Q31). The live stroke is drawn from a `DynamicPattern` geometry that grows by appending points, then replaced by the committed mesh.
  - **Text** is laid out by Qt (`QTextLayout`) on the GUI thread only for the visible page's text block, with the style table forced from §8.9. Layouts are cached and invalidated per paragraph.

### 5.5 Threading model

All thread counts are automatic; there are no user tunables.

| Thread or pool | Count | Runs | Never does |
|---|---|---|---|
| GUI thread (Qt) | 1 | QML, input dispatch, O(1) calls into Rust (enqueue, read an `arc-swap` snapshot), `QQuickItem::update()` | I/O, parsing, rendering, tessellation, hashing, SQLite, keyring calls |
| Qt render thread | 1 | `updatePaintNode`: pointer swaps, `memcpy`, texture upload (≤ 8 new tiles per frame) | Computation |
| tokio runtime | 2 | Network (sync, providers), websocket, SSH, file streaming | CPU-heavy work (handed to rayon/MuPDF via bounded channels) |
| rayon interactive pool | max(1, cores − 1) | `.rm` parse, tessellation, hit tests, transforms, JSON patch, hashing | Blocking I/O |
| rayon background pool | 1-2, lowered OS priority | Search indexing, thumbnails, prefetch parsing | Interactive work |
| MuPDF workers | K = max(1, cores − 1) | Page tiles, text extraction, search quads, export; one `fz_context` family per thread, own `Document` handles, page-affinity routing (`page % K`), priority queue visible > prefetch > thumbnail | Work for another worker's family |
| SQLite writer | 1 | Every write to the catalogue, journal and search index | Reads for the UI |
| SQLite readers | 2-4 (WAL) | Queries for models and search | Writes |

`cores` is `std::thread::available_parallelism()`. Both CPU pools may run at once; interactive jobs are short and epoch-cancelled, so oversubscription is accepted. The R4 §7 spike measures it, and the pool sizes change only through code review.

**Rules:**

- **Results to the GUI are coalesced.** Workers push completed results into a lock-free ready list and set an `AtomicBool`. Only the worker that flips it from false to true calls `CxxQtThread::queue`. The GUI closure drains the list and calls `update()`, so the GUI sees at most one queued event per frame. Use `queue(..).ok()`, never `is_destroyed()` then `queue()` (R4 §3).
- **Cancellation is epoch-based.** Each view has an `AtomicU64` epoch, bumped on every viewport, zoom or page change. Jobs carry their epoch and are skipped when stale. In-flight MuPDF jobs hold a `Cookie` that is aborted when the epoch moves. tokio work uses `CancellationToken`. rayon jobs check the epoch between chunks.
- **Back-pressure:** every channel is bounded. Viewport requests use a latest-wins slot. tokio to CPU hand-off uses `bounded` plus `send().await`.
- **Snapshots:** the catalogue, library view and document models publish immutable snapshots through `arc-swap`; QML models diff consecutive snapshots into minimal row signals.
- **Keyring and SSH prompts** are asynchronous; an unlock prompt never blocks the GUI.

### 5.6 Local storage layout

| Location | Content | Rebuildable? |
|---|---|---|
| `$XDG_DATA_HOME/paperline/<account>/journal.sqlite` | Pending intents, edit states, commit log (S10), provisional-to-final id map. `synchronous=FULL` | **No.** The only irreplaceable state |
| `$XDG_DATA_HOME/paperline/<account>/outbox/` | Staged blobs not yet confirmed on the server | No |
| `$XDG_DATA_HOME/paperline/<account>/catalogue.sqlite` | Documents, pages, tags, sync state, root history, local-only state (trash origins, layer locks, guides), transcriptions, cost ledger. `synchronous=NORMAL` | Partly: transcriptions cost money to rebuild |
| `$XDG_CACHE_HOME/paperline/<account>/blobs/ab/cdef…` | Content-addressed blobs (immutable) | Yes (re-download) |
| `$XDG_CACHE_HOME/paperline/<account>/search.sqlite` | FTS5 index | Yes |
| `$XDG_CACHE_HOME/paperline/<account>/thumbs/` | Thumbnails | Yes |
| `$XDG_CACHE_HOME/paperline/quarantine/` | Copies of unparseable blobs plus a structural report | Yes |
| `$XDG_STATE_HOME/paperline/logs/` | Rotated logs (§13.3) | n/a |
| `$XDG_CONFIG_HOME/paperline/settings.toml` | Non-secret settings, shortcut map | No (user settings) |

Directories are created mode 0700 and files mode 0600. `<account>` is a hash of the server origin and account id, never the account name. A store schema version in each SQLite file drives migrations and downgrade detection (ACC-09).

---

## 6. Data flow

### 6.1 Pairing and tokens

1. The user chooses the server. rmfakecloud: one base URL, probed with `GET /health` ("Working, N clients") as a connectivity and identity check. Discovery responses are never followed (R2 §1.2).
2. `POST /token/json/2/device/new` with `{"code","deviceDesc":"desktop-linux","deviceID":<per-install UUIDv4>}` and the literal header `Authorization: Bearer`. The response body is the device token, stored in the keyring.
3. `POST /token/json/2/user/new` with the device token gives the user token (3 h on rmfakecloud). Decode it without verification to read `exp`, `scopes`, `device-id` and `tectonic`.
4. Gate sync on a `sync:tortoise|fox|hare` scope. With `sync:default`, refuse and explain (S15).
5. Refresh proactively at 80 % of `exp − iat`, and reactively on any 401 (retry the request once). Refreshes are serialised behind one mutex.
6. Never discard the device token on network errors, 5xx, 403 or 429. Only a 401 from `user/new` marks it dead, and even then Paperline keeps it, shows "Re-pair needed" and retries later. After a 401 straight after a server restart, the UI explains the unset `JWT_SECRET_KEY` cause (R2 §2.5).
7. `User-Agent: Paperline/<version> (Linux)`. TLS through rustls with the system roots plus an optional user CA. Plain `http://` is allowed with a warning.

### 6.2 Sync read path (mirror)

1. **Startup:** load the catalogue snapshot; the library renders from cache immediately.
2. **Trigger** (§6.6): `GET /sync/v4/root`, always fresh. If `hash` is absent with generation 0, the account is empty. If the hash equals the cached root, refresh the cached generation and stop.
3. Fetch the root index (`rm-filename: root.docSchema`) and parse it; the schema comes from its first line.
4. **Diff by line:**
   - new doc id: fetch its index, `.metadata` and `.content`;
   - changed line hash: fetch the index, then only the files whose hashes changed;
   - missing line: the document was purged remotely (§6.4).
5. Downloads run in parallel, bounded at 16 requests over HTTP/2 where available. Every blob is verified: SHA-256 equals the name for file blobs and v4 indexes, v3 indexes are checked by recomputing hash-of-hashes, and the `x-goog-hash` CRC-32C is checked when present. A failed verification retries once, then marks that document "download failed" without touching others.
6. Blobs go into the cache by hash. Payloads (`.pdf`, `.epub`, `.rm`, images) are fetched lazily: on open, for the visible and adjacent pages first, then by a low-priority prefetcher. On an rmfakecloud server on the LAN, documents modified in the last 30 days are prefetched in the background; on the official cloud, payloads are fetched on demand only.
7. The catalogue is updated in one transaction per root generation. Docs with `"deleted": true` are hidden but kept. The new snapshot is published; the search indexer and thumbnailer pick up changed blobs.
8. When a remote change touches a document with pending local edits, the rebase runs at the next commit (§6.4). The UI shows remote content merged with the local overlay immediately, using the same merge rules.

### 6.3 Edit → journal → upload → verify → root update

| Step | Action | Failure behaviour |
|---|---|---|
| 1 Intent | `pl-model` turns the user action into intents with provisional ids for new items; the canvas updates optimistically | |
| 2 Journal | Append a `PendingEdit` (base doc hash, intents) to `journal.sqlite` and fsync **before** acknowledging. The header shows "n changes pending" | If the journal write fails (disk full, I/O), the edit is rolled back in the UI with "Not saved: <reason>". No edit is ever shown without being durable |
| 3 Schedule | A commit starts after 2 s of edit inactivity on that document, on window close, on Sync now, or after 30 s of continuous editing. Edits to several documents batch into one commit when they are ready together | |
| 4 Build | From the freshest cached base of each document plus its pending intents: allocate final CRDT ids against the base file's clock and Paperline's author index (§7.2), apply intents, encode changed files losslessly, patch JSON at field level, bump `lastModified`, build the doc index (sorted, write schema §6.3.1) | A build error marks the edit Failed with a structural reason; nothing is uploaded |
| 5 Stage | PUT every new file blob (payloads first), then every new doc index, from the outbox. Each PUT is verified (S1): blobs up to 4 MiB and every index are read back and re-hashed byte-for-byte; larger blobs are verified by `x-goog-hash` CRC-32C plus `Content-Length`, aborting the GET after headers. Blob PUTs retry on network errors, 429 and 5xx with jittered backoff, up to 5 times (idempotent) | Exhausted retries: the edit stays Pending with "Upload failed, will retry"; staged orphans are harmless |
| 6 Commit | Run the CAS loop (below) with the ops `InsertDoc` / `ReplaceDoc { base }` / `PurgeDoc { base }` | |
| 7 Record | Append `(time, base root, base generation, new root, new generation, ops)` to the commit log before the PUT (as `Committing { expect_root }`) and after it (as `Committed`). Map provisional ids to final ids; drop the outbox entries | |
| 8 Publish | Header "Saved"; the server broadcasts SyncComplete to the tablet | |

**CAS loop** (R2 §3.7, hardened):

```
for attempt in 0..8:
    (H, G, _) = GET /sync/v4/root                          # never from cache (S2)
    R = GET root index H; parse, keep raw lines
    for op in ops: check the precondition on R (id absent, or line hash == op.base); else REBASE(op)
    R' = apply ops at line level; every other line stays byte-identical (S4)
    validate R': ordinal sort, unique ids, v4 counts and sizes, every hash staged-and-verified or present
                 in R, entry-count guard (no more lines removed than the explicit purge set) (S5)
    PUT R' (rm-filename: root.docSchema); verify by read-back
    validate H' matches ^[0-9a-f]{64}$ (S3); never PUT a blob named "root" (S9)
    resp = PUT /sync/v3/root {broadcast: true, generation: G, hash: H'}   # no transport retry (S7)
      200          -> require resp.hash == H'; success
      412          -> backoff (full jitter, base 25 ms, cap 30 s); continue
      network/timeout -> GET root: hash == H' ? success : continue
      other        -> abort; nothing committed
return error after 8 attempts (S8); the edit stays Pending and the UI says so
```

Success is reported only after the 200 (or a confirming root read). A failed commit never shows "Saved".

#### 6.3.1 Write schema

| Server | Root index | Doc indexes | Reading |
|---|---|---|---|
| rmfakecloud (always reports schema 3) | v3 (default; v4 only after §20 Q9 is settled) | v3 | Either schema, decided per index by its first line; accept a root hash matching either algorithm |
| Official, schema 4 | v4 | v4 | same |
| Official, schema 3 | v4 (new v3 roots are rejected) | v3 | same |

The schema is a per-server setting with these defaults (advanced disclosure in Settings).

### 6.4 Conflict handling and merge policy

A conflict is detected when an op's precondition fails inside the CAS loop (the document changed since its base), or when a 412 arrives and the re-read root shows the touched document changed. The rebase re-applies **intents**, not bytes, to the new remote state.

| Data | Remote change since base | Policy |
|---|---|---|
| Other documents' root lines | any | Untouched: line-level application |
| `.metadata`, a different field | yes | Re-apply Paperline's field patch to the new JSON |
| `.metadata`, the same field (name, parent, pinned) | yes | Remote wins; persistent notice with **Re-apply** |
| Move or rename of a document the tablet trashed or purged | yes | Ask: Restore and apply / Discard |
| Document tags, page tags | yes | Set merge: additions are unioned; a removal applies only if the tag is still present |
| `.content` page registers (idx, template, deleted, redir) | the same register changed | Remote wins; notice with Re-apply |
| `.content` page registers | not changed | Re-apply with a fresh timestamp above the field's current counter |
| New pages | any | Re-apply; idx keys regenerated between the new neighbours |
| `.rm` new items (strokes, text, layers, images, groups) | any | Re-apply to the new remote file: author index re-registered or reused, ids allocated from the new file's clock, origins re-resolved (a deleted origin is still a valid origin) |
| `.rm` delete of an item | already deleted remotely | No-op |
| `.rm` move/transform of an item | item deleted remotely | Dropped; notice "A stroke you moved was erased on the tablet" |
| `.rm` LWW values (layer name, visibility, paragraph style) | same register changed | Remote wins; notice with Re-apply |
| Purge (Delete permanently) | document changed since base | That purge is aborted; ask |
| Pending edits on a document purged remotely | — | Edits held; offer "Save as a new document" (re-created under a new UUID from base + intents) or Discard |
| Remote version unparseable | — | Document becomes read-only and its blobs are quarantined; pending edits held until a Paperline update can parse it |

The tablet commonly rewrites a document soon after Paperline changes it (pages, thumbnails, last-opened) [I]. That is a normal remote update, not a conflict. Page-content concurrency with unsynced tablet edits relies on the tablet's CRDT merge of `.rm` files [C/I, R3 §3.1], which V14 verifies before `ink` or `text` is enabled.

### 6.5 Offline behaviour

- Everything cached stays browsable and searchable. Uncached payloads show "Not downloaded" with the size.
- Edits are accepted and journaled when their edit class is enabled; the header shows "Offline · n pending".
- On reconnect: token refresh, root poll, mirror, then commits in journal order with rebase. Long offline periods may produce several notices; they are grouped per document.
- Transcription with cloud providers fails fast with "Offline"; local providers work.

### 6.6 Notifications and polling

- Websocket `GET /notifications/ws/json/1` with the user token on the handshake. Act only on `SyncComplete`; ignore messages whose `sourceDeviceID` equals Paperline's own device id; debounce 1 s, then mirror.
- Reconnect with exponential backoff (1 s → 60 s, jitter), refreshing the token first when it is near expiry. The official cloud drops the socket every few minutes; rmfakecloud drops notifications when a client's buffer is full and loses all messages sent while disconnected (R2 §6), so polling remains mandatory.
- Poll `GET /sync/v4/root` at startup (unless "At startup" is off), on reconnect, on window focus (at most once per 30 s), on Sync now, and every interval (5 min default; 15 min; manual). An unchanged hash costs one small request.
- The MQTT broker and `/sync/v2/sync-complete` are not used.

### 6.7 Undo, redo and "undo last commit"

- **In-session undo** works on the model: each command has an inverse expressed as new intents. Tombstones are permanent, so undoing a delete re-inserts a copy of the item under a new id with `move_id` pointing at the deleted one [I]. Undo across a commit simply creates new intents; nothing is rewound on the server.
- **Undo last commit** (Library → Sync card → History) is a new CAS that restores the previous root lines of the documents that commit touched, after confirmation. It is not a rewind of the root pointer, so changes to other documents made since are kept (S10). Each restored line carries the precondition "line hash still equals what that commit wrote"; a document the tablet has changed since is skipped and reported, never overwritten.

---

## 7. Formats and write-safety rules

Paperline is one more replica of a CRDT the tablet already merges (R3 §3.1). The rules below are MUST-level for `pl-format` and `pl-sync`. Each rule has a unit or property test (§15).

### 7.1 Reading rules

| Area | Rule | Source |
|---|---|---|
| File set | Treat a document's file list as open. Preserve every entry in its doc index, including unknown ones | R2 §3.1, R3 §1.1 |
| `.metadata` | Untyped JSON. Times are decimal ms-epoch **strings**. Two generations coexist (with and without the legacy `deleted/modified/synced/metadatamodified/version` keys) | R3 §1.2 |
| `.content` | `formatVersion` 1 (`pages[]` + `redirectionPageMap`) or 2 (`cPages`). Reading order = live entries sorted by `(idx, id)`; JSON order is not reading order. Deleted entries stay in the list. Missing `redir` = inserted note page. Ignore `.pagedata` whenever `cPages` exists | R3 §1.3, R3 §1.4 |
| Tags | Accept objects `{name, timestamp}` and legacy plain strings | R2 §4.3 |
| `.rm` header | 43-byte ASCII header "reMarkable .lines file, version=6" + 10 spaces; blocks = u32 LE length, u8 0, u8 min, u8 cur, u8 type, payload | R3 §2.2 |
| `.rm` fields | Parse by tag, never by position; optional fields may be absent (SceneInfo 5 may be missing while 6+ exist); never read past the current block or sub-block end | R3 §2.1 |
| `.rm` unknown | Unknown block types and trailing bytes are kept verbatim | R3 §3.2 |
| Author table | UUID bytes are RFC 4122 big-endian (not rmscene's `bytes_le`); indices 1..n; 0 is the implicit initial author | R3 §2.4 |
| CRDT order | Expand deleted runs before ordering; origins may point inside runs; concurrent siblings with identical origins order higher author first; an origin that cannot be found is an error for writing (read: treat as start/end and flag) | R3 §2.8 |
| Coordinates | §8.6 | R3 §2.7 |
| Indexes | Accept type `80000000` or `0` in either schema; split each line into exactly five fields; require 64-hex hashes; never validate `size`; v4 counts must match | R2 §3.3 |
| Hashes | File blobs and v4 indexes: `sha256(bytes) == name`. v3 indexes: hash-of-hashes over the ordinal-sorted child hashes. Never verify a v3 index by hashing its bytes | R2 §3.4 |

### 7.2 Writing rules

| # | Rule | Source |
|---|---|---|
| W1 | **Lossless passthrough.** Unmodified blocks are written back verbatim, header included. A modified block re-encodes its known fields and appends unknown fields and trailing bytes in their original order. New blocks use the (min, cur) versions of the block catalogue | R3 §3.2 |
| W2 | **Canonical block order:** `0x09`, `0x00`, `0x0A`, `0x0D` (image declarations `0x0E` before the tree [I]); all `0x01`; `0x07` if present; all `0x02`; item blocks grouped contiguously by parent. A node exists before anything references it | R3 §2.3 |
| W3 | **Edits are append-only:** inserts of new items, tombstones, new LWW values, tree moves. Never change an existing item's id, origins or `deleted_length` semantics | R3 §3.1 |
| W4 | **Never physically delete** items, deleted runs, tree nodes or page entries | R3 §3.6 |
| W5 | **One author UUID per installation**: a v5 UUID from a Paperline namespace and a random install id, persisted in the catalogue. Never reuse a UUID published anywhere (test files included) | R3 §3.3 |
| W6 | **Author registration.** Per `.rm`: if absent, add the UUID at index max + 1 (≤ 255), big-endian bytes. Per `.content`: add `{"first": "<uuid>", "second": max + 1}` to `cPages.uuids` if absent. The two indices are independent | R3 §3.3 |
| W7 | **Clock.** `clock = max` over every CrdtId counter in the file (items, origins, LWW timestamps, move ids, line field 6, anchors, tree ops), plus `id + len − 1` for text runs and `id + deleted_length − 1` for deleted runs, excluding the sentinels `0:0xFFFFFFFFFFFE/F`. Next id = `(me, ++clock)`, allocated in edit order. `.content` timestamps are per field: `"<myIdx>:<that field's counter + 1>"` | R3 §3.4 |
| W8 | **LWW safety.** Because xochitl's comparison order is unknown (§20 Q1), new timestamps use a counter above everything in the file **and** Paperline's author index is above all existing ones at registration | R3 §3.6 |
| W9 | **Add stroke:** parent = layer; left = the last id in the layer's sequence including tombstones (the last id of a trailing run); right = `0:0`; deleted_length 0; tool, colour, `thickness_scale`, `starting_length` 0, v2 points, field 6 = `0:1`; ARGB field 8 only with colour 9 | R3 §3.5 |
| W10 | **Point units:** v2 records (x, y f32; speed u16; width u16 = 4 × px; direction u8; pressure u8). Use device-typical ranges from the inverse pen model (§8.5); a tiny width renders as nothing on the tablet | R3 §2.4 |
| W11 | **Delete stroke:** rewrite its block with the value omitted and `deleted_length = 1`, keeping item, parent, left and right; or emit a `0x08` tombstone with the same envelope | R3 §3.5 |
| W12 | **Move/transform:** a new line with the transformed points and `move_id` = the old id, then delete the old item. Whole groups move with a SceneTree move op [I] | R3 §3.5 |
| W13 | **Typed text:** split runs at the insertion point; new text consumes `len` counters; a new paragraph gets a style entry keyed by its `\n` id; bold/italic are format-code items (1/2 bold on/off, 3/4 italic on/off); deleted fragments keep their original right origin and chain their left origins. A page without text gets a RootText `0:0` with geometry (−468, 234, width 936) and field 5 [I]. Update PageInfo text counts [I] | R3 §3.5 |
| W14 | **New pages:** append a `cPages` entry `{id, idx, template}` (plus `redir` only for real source pages), `pageCount += 1`, set `modifed` (sic), and either no `.rm` (an unannotated page needs none) or the default skeleton with author-0 ids `0:1, 0:11, 0:12, 0:13` and SceneInfo paper size | R3 §3.5, R3 §4.1 |
| W15 | **Page keys:** `IdxKey::between` generates a key strictly between its neighbours, different from both, never empty (base-26 midpoint, extending length when adjacent). Sort by `(idx, id)` to tolerate duplicates | R3 §1.3.4 |
| W16 | **`.content` is a CRDT:** keep deleted entries and `uuids`; bump only the registers you change; never rewrite `idx` values you did not change; `pageCount` = live pages; keep `sizeInBytes` an approximate string | R3 §3.6 |
| W17 | **JSON patching:** patch `.metadata` and `.content` as untyped, order-preserving JSON, touching only the target keys. Never regenerate `.content` for an existing document. Do not add legacy keys to new-generation metadata. On any change set `lastModified` to now (ms string) | R2 S6, R3 §1.2 |
| W18 | **Leave untouched:** `.pagedata`, `.local`, thumbnails (never uploaded), EPUB text settings (`textScale`, `margins`, `lineHeight`, `fontName`, `textAlignment`) | R3 §1.4-1.6, R3 §4.3 |
| W19 | **New uploads** (PDF/EPUB): payload + `.metadata` + `.content` in the richer rmjs shape (+ `.pagedata` = `"\n"`); the tablet builds `cPages`, page UUIDs and the EPUB PDF | R2 §4.1, R3 §1.7 |
| W20 | **Highlights on PDF/EPUB pages** are written as Highlighter strokes (tool 18), not GlyphRange items, until third-party GlyphRange acceptance is verified (§20 Q6) | R3 §4.3 |
| W21 | **Images** use the 3.27 native blocks (`0x0E`/`0x0F`, PNG at `<doc>/<page>/<file>`) only after V12 | R3 §2.4 |
| W22 | **Never** use rmscene-style "simple text document" skeletons (random author, `bytes_le`, no SceneInfo) | R3 §3.6 |

**Sync safety rules (R2 §9) and where they are enforced:**

| Rule | Hazard | Enforced in |
|---|---|---|
| S1 | Root points at a missing or truncated blob | `Committer::stage` verification (§6.3 step 5) |
| S2 | Lost updates from a stale base | CAS loop reads the root inside each attempt |
| S3 | Malformed root hash accepted by rmfakecloud | 64-hex validation before `PUT /sync/v3/root`; never an empty hash |
| S4 | Dropping lines for unparseable or `deleted:true` docs | Line-level application; byte-identical passthrough |
| S5 | Invalid index or mass removal | Validation plus entry-count guard |
| S6 | Lossy JSON round-trip | W17 |
| S7 | Blind retry of the root PUT | No transport retry; root read after network errors |
| S8 | Silent give-up after N conflicts | Bounded loop returns an error |
| S9 | PUT to blob id `root` | Only validated 64-hex ids are PUT |
| S10 | No undo for purges | Commit log; undo last commit (§6.7); delete = Trash by default |
| S11 | Same device id as the tablet | Per-install UUIDv4 |
| S12 | Device token discarded on a transient failure | §6.1 step 6 |
| S13 | Orphans and cycles | Parent-graph validation in every `meta` op; folder purges include descendants |
| S14 | Concurrent page edits | Doc-hash precondition + intent rebase (§6.4); V14 |
| S15 | Writing to a sync 1.0 account | Scope gate in §6.1 |

### 7.3 Edit classes and feature flags

| Class | Operations | Files written | Validation cases | Milestone |
|---|---|---|---|---|
| `meta` | Rename, move, pin, tags, trash, restore, purge, new folder, copy document, new notebook, PDF/EPUB/`.rmdoc` upload | `.metadata`, `.content` tags, new documents | V16, V17, V18, V19, V22 | M3 |
| `pages` | Add, duplicate, delete, reorder pages; template change; page tags; quick sheet; note-page copy between documents | `.content` `cPages`, new or copied `.rm` | V10, V11 | M4 |
| `ink` | Draw, erase, area erase, move/scale/rotate, align/distribute, duplicate, delete strokes | `.rm` | V01-V05, V14 | M4 |
| `text` | Typed text editing and styles, checkbox toggles, text block placement, inserting transcriptions as text | `.rm` RootText, TreeNode anchors | V07, V08, V09, V14 | M4 |
| `layers` | Add, rename, hide, reorder, merge down, delete layers | `.rm` SceneTree/TreeNode/GroupItem | V06 | M4 |
| `images` | Insert, move, delete images | `.rm` `0x0E/0x0F`, PNG assets | V12 | M4 |
| `groups` | Group and ungroup | `.rm` sub-group nodes | V13 | M4 |

**Flag mechanism:**

- A versioned file `validated.toml` in the source tree lists, per class, the device model, the tablet software range validated, and the validation report that proves it. Release builds enable exactly the listed classes. A class that is not listed is disabled: its controls stay visible, disabled, with an explanation.
- **Experimental override** exists only in builds compiled with the Cargo feature `experimental-edit`, which packaged releases never enable. It restricts every write of the experimental classes to documents inside a folder named "Paperline validation" that contains only synthetic documents, and shows a persistent banner.
- **Tablet software outside the validated range** (when the version is known through SSH, §11.6): the affected classes are disabled for that account by default; the user can enable them per class with an explicit confirmation naming the software version. An unknown version does not block.
- **Format-level guard:** a page containing a block type or block version newer than the catalogue in §7.1 is read-only regardless of flags (VIEW-12). Unknown fields inside known blocks do not block editing, because W1 preserves them.

### 7.4 On-device validation protocol

Editing of real libraries is enabled per class only after this protocol passes for that class.

**Setup:**

- A reMarkable 2 at the target software version, syncing to the self-hosted rmfakecloud server.
- Before every session: a verified tablet backup (DEV-03) and a copy of the server's data directory (the server sub-project's backup).
- A "Paperline validation" folder holding only documents generated by Paperline's fixture generator or drawn on the tablet for the purpose.

**Procedure per case:**

1. Generate the synthetic fixture.
2. Run the scripted Paperline edit and commit it; record every blob written.
3. Let the tablet sync (Wi-Fi on; open the folder).
4. On the tablet, check the case's visual checklist (renders, positions, styles, no error dialog). Capture the tablet's own export of the page (PDF/PNG) for the record.
5. For concurrency cases: edit the same page on the tablet, with the tablet offline when the case requires it, then reconnect.
6. Sync back into Paperline and run the structural scanner:
   - every expected item present, or tombstoned as the case predicts;
   - all origins resolvable;
   - `.rm` and `.content` author tables consistent;
   - block versions within the catalogue;
   - the tablet's merge counters as expected;
   - the tablet-saved file round-trips byte-identically through Paperline.
7. Optional ground truth: the tablet's `SCENE_FILE_V6_DEBUG=1` JSON dump (R3 §3.7). Enabling it changes tablet configuration, so it follows the DEV-05 write rules.

**Pass:** every check of a case passes on two consecutive runs. **Record:** `docs/validation/<device>-<software>.md` with per-case results, the Paperline commit, and structural-diff summaries. Records contain no document content, and author UUIDs are replaced with fixed synthetic values.

| Case | What is verified | Classes |
|---|---|---|
| V01 | New strokes: every pen × every palette colour × each width preset on a note page; visual match of tablet export vs Paperline render | `ink` |
| V02 | Strokes on PDF pages (portrait, rotated, non-zero crop box) and on EPUB pages: same positions on the tablet | `ink` |
| V03 | Stroke deletion in both forms (value-omitted run, `0x08` tombstone) | `ink` |
| V04 | Move, scale, rotate (`move_id` recipe); group move by tree move [I] | `ink` |
| V05 | Partial erase (stroke split) and area erase | `ink` |
| V06 | Layers: add up to 5, rename, hide, reorder, merge down, delete | `layers` |
| V07 | Typed text: insert, delete mid-run, every paragraph style including nested lists, bold/italic, checkbox toggle; confirms which code-3 variant is Subheading vs Subheading 2 (§20 Q12) | `text` |
| V08 | Create a text block at a position, move it, change its width | `text` |
| V09 | Strokes anchored to text stay with their lines after Paperline text edits | `text` |
| V10 | Pages: add (notebook, PDF, EPUB), duplicate, delete, reorder, template change, page tags, quick sheet | `pages` |
| V11 | Cut/copy/paste note pages between documents | `pages` |
| V12 | Image insertion (PNG; JPG converted to PNG); asset UUID byte order (§20 Q7) | `images` |
| V13 | Group and ungroup survive a tablet round trip and tablet edits | `groups` |
| V14 | Concurrency: the tablet edits a page offline while Paperline edits the same page; both changes survive after reconnect; repeated with each side committing first | `ink`, `text` |
| V15 | Concurrent `.content` change (page reorder on both sides): no corruption, winner recorded (§20 Q2) | `pages` |
| V16 | Library metadata: rename, move, pin, document and folder tags, trash, restore, purge with descendants, new folder, copy document | `meta` |
| V17 | New notebook from minimal `.content` opens on the tablet and accepts drawing (§20 Q5) | `meta` |
| V18 | PDF and EPUB upload: appear, open; the tablet generates the EPUB's PDF and Paperline renders it | `meta` |
| V19 | `.rmdoc` import | `meta` |
| V20 | LWW order probe: concurrent change of one register with chosen counters and authors; records which wins (§20 Q1) | all `.rm`/`.content` classes |
| V21 | v4 root on rmfakecloud accepted by the tablet (§20 Q9); only needed before switching the default | sync |
| V22 | A doc index with an extra unknown file entry survives a tablet round trip | `meta` |

---

## 8. Rendering

### 8.1 Page composition

From bottom to top:

1. White paper.
2. Background: the PDF/EPUB page tile (if SceneInfo `root_document_visible` is true [I]) or the template (if `background_visible` is true and the template is not hidden locally [I]).
3. Text highlights (GlyphRange rects, ARGB colour, multiply blend).
4. Typed text [I: z-order relative to ink unverified].
5. Ink layers in tree order, each in CRDT z-order with deleted runs expanded, only layers with TreeNode `visible` true.
6. Overlays.

Text-anchored sub-groups are positioned relative to their anchor character's line (§8.9).

### 8.2 MuPDF worker pool

- **Dependency:** `mupdf` (messense/mupdf-rs) pinned to a git revision on `main`, because the thread-scaling, store-size, zero-copy and soundness fixes are not in crates.io 0.8.0 (R4 §1.1). It is the only git source cargo-deny allows. Paperline carries a fork if the MuPDF 1.28 update stalls.
- **Features:** `default-features = false`; enable only what PDF input and PDF/PNG/SVG output need. mujs (PDF JavaScript), tesseract, docx output, and HTML/EPUB input are disabled, because EPUBs are rendered from the tablet's PDF. The exact flag set is fixed by spike R4 §7 #1.
- **Workers:** K = max(1, cores − 1) dedicated `std::thread`s. Each calls `init_thread_context(Some(store_max))` with `store_max = 192 MiB / K`, so the total MuPDF store stays at 192 MiB for any K. Below about 16 MiB per worker the store loses effectiveness; that is one input to §20 Q27.
- Each worker opens its **own** `Document` (reopening the cached path, or `from_shared_bytes` over an `Arc<Mmap>` kept in the same struct). Password-protected documents are authenticated on each worker with the session password.
- **Routing:** page affinity `page % K`, so each worker's 32-entry `DisplayList` LRU and store stay warm. Text extraction, search quads and export of page N run on worker N % K.
- **Tiles:** 512×512 RGBA via `Device::from_pixmap_with_clip` + `DisplayList::run_with_cookie`, written into pooled Rust buffers through a small `fz_new_pixmap_with_data` wrapper (upstreamable; fallback: one `memcpy` per tile).
- Each worker has a three-level priority queue (visible > prefetch > thumbnail). A stale epoch aborts the cookie.
- A MuPDF error on a page is caught per job. The worker drops that page's cached state and reports `PageError { page, reason }`. Three consecutive failures on one document reopen the worker's `Document`.

### 8.3 Tiles and caches

| Cache | Budget | Mechanism |
|---|---|---|
| MuPDF store | 192 MiB total (`store_max` × K) | Per-thread context limit |
| DisplayList LRU | 32 pages per worker | `quick_cache::unsync` |
| Raster tiles, CPU (pre-upload) | 64 MiB | `quick_cache::sync`, weight = bytes; evicted after upload |
| GPU tile textures | 192 MiB | C++ LRU keyed `(doc, page, level, tx, ty)` |
| Ink meshes | 64 MiB | Weight = vertex + index bytes; off-screen pages evicted first |
| Thumbnails | 32 MiB in memory; on disk in the cache dir | Separate cache |

- Budgets are fixed in code and halve when every window is hidden or minimised. Initial values come from R4 §3, tuned only from heaptrack scenario data (§16.5).
- **Zoom levels** step by ×1.25 and render at `zoom × devicePixelRatio`. During pinch or scroll, existing textures scale on the GPU; visible tiles re-render about 100 ms after the gesture settles, visible first.
- **Prefetch:** an extended viewport of one screen on each side plus the adjacent pages.
- **Upload pacing:** ≤ 8 new tiles per frame.

### 8.4 Ink tessellation and the GPU path

| Ink class | Pens | Geometry (Rust, rayon) | Shader |
|---|---|---|---|
| Capsule | Ballpoint, Fineliner, Marker, Calligraphy, Mechanical pencil | One quad per segment; vertex = `(p0, p1, r0, r1, rgba, corner)` in page space | Capsule SDF with analytic antialiasing: round joins and caps, resolution-independent, so zoom needs no re-tessellation |
| Translucent | Highlighter, Shader, Pencil, Paintbrush | One outline polygon per stroke (`lyon` fill of a variable-width stroke outline, nonzero rule), so a stroke never darkens over itself; tolerance in screen pixels, re-tessellated when zoom passes the tolerance factor | Highlighter/Shader: flat colour × opacity, multiply blend. Pencil/Paintbrush: alpha from pressure × a procedural grain texture sampled in page space (no texture swim on pan) |
| Eraser lines in files (tool 6, erase area 8) | — | As capsules or polygons | Destination-out inside an offscreen layer for that layer only, so the PDF underneath stays visible. Used only on pages that contain such lines [I: whether files contain them is unverified, R4 §2.2] |

- **Meshes** are per (page, layer, chunk) with ≤ 65,535 vertices and 16-bit indices, so the scene graph can batch them.
- They cross to C++ as `rust::Box<InkMesh>`; C++ reads `rust::Slice<const InkVertex>` and copies once into `QSGGeometry` (`StaticPattern` for committed ink, `DynamicPattern` for the live stroke and lasso).
- Rust and C++ struct layouts are guarded with `static_assert(sizeof…)` and a layout test.
- The material set is small (two ink materials, one highlight, one texture), to stay near the scene graph's "fewer than 10 batches" target.
- **Live stroke:** input points append to a `DynamicPattern` strip, using the same capsule material with the provisional pen model. On release, Rust builds the committed mesh and swaps it in when ready (epoch-checked).
- **Hit testing** uses an `rstar` R-tree of stroke bounding boxes per page, then exact segment-distance or point-in-polygon tests on rayon.

### 8.5 Pen models and calibration

| Pen | Tool ids (v1 / v2) | Class | Starting model (rmc, MIT) |
|---|---|---|---|
| Ballpoint | 2 / 15 | Capsule | Width `(0.5 + p) + w − 0.5·(s/50)`; grey intensity from pressure and speed, capped dark |
| Fineliner | 4 / 17 | Capsule | Constant `1.8 × thickness_scale` |
| Marker | 3 / 16 | Capsule | `0.9·(w − 0.4t) + 0.1·last` |
| Pencil | 1 / 14 | Translucent | Width from base, pressure, tilt, speed (capped 10 × base); opacity from pressure; grain |
| Mechanical pencil | 7 / 13 | Capsule | `base²` constant; opacity 0.7; light grain |
| Paintbrush | 0 / 12 | Translucent | `0.7·((1 + 1.4p)·w − 0.5t − s/50)`; lightened by pressure/speed; bristle grain |
| Calligraphy | 21 | Capsule | `0.9·((1 + p)·w − 0.3t) + 0.1·last`; nib-direction width |
| Highlighter | 5 / 18 | Translucent | Fixed width 15, square cap, opacity 0.3, ARGB colour |
| Shader | 23 | Translucent | Fixed width 12, opacity 0.1 × ARGB alpha |

(p = pressure/255, s = speed/4, w = width/4, t = direction·2π/255; R4 §2.2.) Colours are the tablet codes (R3 §2.6) mapped to RGB with rmc's palette. Colour code 9 takes the ARGB value from line field 8. Paperline renders colours in colour on every device model, matching tablet exports [I].

Pen parameters live in a versioned data file `pen-models.toml`, loaded by `PenRegistry`. Code changes are not needed to tune them.

**Calibration plan (forward model: render tablet ink like the tablet):**

1. Paperline generates a synthetic "Pen calibration" notebook. Each page has boxes drawn as guide strokes, labelled per pen and width preset.
2. On the tablet, the developer fills every box: slow and fast straight lines, light-to-heavy pressure ramps, a tilt sweep (pencil, marker, paintbrush, calligraphy), circles (direction), overlapping highlighter and shader passes, and eraser passes over strokes.
3. Paperline syncs the pages' `.rm` files. The tablet's own rendering of the same pages is captured with the tablet's export (PDF and PNG); the export route is fixed in the M1 calibration spike.
4. Each golden is a pair (`.rm`, device raster). Before commit, a scrubber replaces author UUIDs with fixed synthetic UUIDs and strips metadata. The content is calibration strokes only, so it qualifies as a synthetic fixture (§15.2).
5. Parameters are fitted per pen by minimising (1 − SSIM) between Paperline's offscreen render and the device raster over that pen's crops (grid search, then Nelder-Mead).
6. **Pass:** SSIM ≥ 0.95 per pen on held-out crops at 226 dpi (proposed, for review).

**Inverse model (write desktop strokes the tablet renders as intended):** the tablet renders stored per-point fields with its own brushes, so Paperline must synthesise plausible fields from desktop input.

- `width` = f(pen, preset, pressure), fitted from the per-point widths the tablet recorded on the calibration pages.
- `speed` from event timestamps, scaled to the tablet's units fitted from the same pages.
- `direction` from the input device's tilt azimuth when reported, otherwise the tool's observed typical value [I].
- `pressure` from the device; constant 128 for a mouse or with pressure off.

V01 closes the loop: Paperline-drawn calibration strokes are exported from the tablet and compared with Paperline's render under the same SSIM threshold.

### 8.6 Coordinates

| Page kind | Frame | Units |
|---|---|---|
| Notebook / note page | x = 0 at the horizontal centre, y = 0 at the top | Device pixels: 226 dpi, 1404×1872 (reMarkable 2); Paper Pro 1620×2160 at 229 dpi. Content may extend beyond the page (scrolled pages); the canvas extends to show it |
| PDF/EPUB-backed page | x = 0 at the centre of the PDF page's **crop box**, y = 0 at its top; `/Rotate` honoured (w/h swapped for 90/270) | 1 unit = 72/226 pt (Paper Pro scale [?], §20 Q14) |
| Inspector values | Origin at the page's top-left | mm = units × 25.4/226 (reMarkable 2) |

### 8.7 EPUB

- Render the PDF the tablet generated and synced (`<doc>.pdf`, 445×594 pt pages = 1404×1872 at 226 dpi), mapping page entries through `redir` like any PDF-backed document.
- **Never** call MuPDF `layout()` on the EPUB, never re-paginate, and never change EPUB text settings (W18).
- An EPUB with no generated PDF yet (never opened on a tablet) shows the state "Open this book on your tablet once so it can lay out the pages", with title and author from `.content` `documentMetadata`. It is searchable by name only.
- When the tablet re-paginates (new text settings), the new PDF blob and the tombstoned and new page entries arrive as an ordinary remote update. Annotations stay on their page entries as the tablet left them.

### 8.8 Templates

- **Built-in template names** (`Blank`, `P Lines medium`, `P Grid small`, `P Dots S`, …; `P ` = portrait, `LS ` = landscape) render as clean-room procedural approximations: lines, grids, dots, margins and spacing chosen by name pattern. Unknown names render blank, and the Page tab shows the stored name.
- **Methods templates** (`"<templateDocId>:p"`) render from their synced `.template` JSON with a sandboxed evaluator: constants, arithmetic, comparisons and ternary over `templateWidth`, `templateHeight` and `parentWidth`, plus `repeat`. No function calls; depth and size limits apply.
- **The picker** lists the approximated built-ins, every template name already used in the library, and the Methods templates in the library. The value written is the name; the tablet renders its own asset.
- No proprietary template image is shipped or fetched (§20 Q20).

### 8.9 Typed-text layout and fonts

Decision: the closest open fonts, no derivative font. Paperline forces the tablet's style table (R5 §1.2) in code: pixel sizes, line pitch, block margins, indent and text width. Only glyph shapes, advances and kerning come from the open fonts. Text is laid out with `QTextLayout`, hinting off (`PreferNoHinting`), Qt default kerning and ligatures.

| Tablet style | Tablet font | Paperline font and instance | Size | Inline bold | Block top margin | Line pitch |
|---|---|---|---:|---|---:|---|
| Title | Serif Small, requests 300 (resolves to 400) | Source Serif 4, `opsz` 20, **wght 400 requested** (Source Serif 4 has a Light face, so requesting 300 would pick it) | 64 px | 700 | 88 px | 75.50 (single) |
| Subheading | Serif Small 400 | Source Serif 4, `opsz` 20, wght 400 | 46 px | 700 | 56 px | 54.27 (single) |
| Subheading 2 | Sans Medium 500 | IBM Plex Sans, wght 540 | 36 px | 800 on the tablet → 700 (Plex's maximum) | 40 px | 42.47 (single) |
| Body, bullets, checkboxes, numbered | Sans Regular 400 | IBM Plex Sans, wght 440 | 32 px | 700 → Plex wght 680 | 24 px | 45.30 within a paragraph; 69.30 paragraph to paragraph |
| Checkbox checked | as above + strike-out | as above + strike-out | | | | |

- "Titles/headings in Source Serif 4, body/lists/subheadings in IBM Plex Sans" is read through the tablet's own table: the serif styles are Title and Subheading; Subheading 2 is the sans subheading.
- Italic uses each family's italic. Indent and tab width are 48 px. Text width is the stored RootText width, default 936 px.
- Line pitch and margins are set from the table, not from the fonts' metrics. Plex's own line height (41.59 px at 32 px against the tablet's 37.75) is overridden, so lines sit at the tablet's vertical positions.

**Expected mismatch (stated, not hidden).** Measured in R5 against the tablet's fonts, with Qt's text engine over a width sweep:

| Style | Paperline font | Lines breaking differently (sweep) | At 936 px |
|---|---|---:|---:|
| Body | Plex wght 440 | 4.9 % | 2 of 58 lines |
| Body bold | Plex wght 680 | 4.5 % | 6 of 61 |
| Subheading 2 | Plex wght 540 | 6.5 % | 5 of 66 |
| Subheading | Source Serif 4 | 20.8 % | 13 of 81 |
| Title | Source Serif 4 | 20.3 % | 27 of 110 |
| Serif italic / bold | Source Serif 4 | 10.1 % / 10.8 % | 8 of 77 / 5 of 118 |
| Body italic | Plex italic | not measured [?] | |

Consequences:

- Text content is never affected: Paperline stores characters, and the tablet lays them out with its own fonts.
- On Paperline's screen, a paragraph whose breaks differ is one line longer or shorter. Strokes anchored to characters below that point appear shifted by one or more line pitches **in Paperline's view only**. Headings are usually one line, so their higher rate matters less.
- Documents with typed text carry an "Approximate text layout" note in the Info tab.
- A per-release manual check compares tablet screenshots of a typed corpus with Paperline's rendering (§15.7). CI pins Paperline's own break positions as a regression test.

**UI fonts:** the same two families (§4.1). Fonts are bundled and loaded with `QFontDatabase::addApplicationFont` so versions are pinned; OFL texts ship alongside. Non-Latin text falls back through fontconfig, and fidelity is not a goal. No reMarkable font is shipped, extracted, or loaded through a dedicated feature.

### 8.10 Export

Export runs in Rust through MuPDF document writers, on the MuPDF pool, off the GUI thread.

| Format | Background | Ink | Text |
|---|---|---|---|
| PDF | Original PDF pages grafted as vector; templates drawn as vector | Vector outlines from the same pen models (capsule pens: outline via `lyon` stroke-to-fill; translucent pens in multiply/opacity transparency groups) | Real text with embedded font subsets |
| PNG | Rasterised by MuPDF at the chosen DPI (default 226) | Same outlines rasterised | Rasterised |
| SVG | MuPDF SVG writer | Paths | Paths or text |
| `.rmdoc` | Zip of the document's synced files from the cache, byte-identical | | |

- **Keep password protection** re-encrypts the output with the source document's password [I: MuPDF encryption options, verified in M1].
- **Consistency:** a golden test compares the screen path (offscreen QRhi capture) with the export raster at the same DPI, SSIM ≥ 0.98 (proposed).

### 8.11 Editing overlay

- **Lasso:** O(1) per input event (append to a `DynamicPattern` strip); hit test on release on rayon.
- **Drag, scale, rotate:** the selected items' nodes are reparented under a `QSGTransformNode`, so one matrix changes per frame. On release, Rust applies the transform (W12), rebuilds the affected meshes, and swaps them when ready.
- Rotation snaps to 15° with Shift; scale keeps the aspect ratio with Shift.
- **Snapping** (DRAW-06): threshold 6 screen px (proposed); snap lines drawn in `accent`; Alt suspends snapping.
- **Grid** (default 5 mm, set in the Page tab), **guides** and **rulers** are view-local state stored in the catalogue per document.

---

## 9. Transcription and AI providers

### 9.1 Principles

- **On demand only.** A request starts from Transcribe (action pill, header button, Ctrl+T) or a confirmed notebook job. Nothing runs in the background or on sync.
- **What is sent is visible:** the panel shows the exact crop (§4.5).
- **Results are reviewed before use** and are never inserted into a document automatically.
- Cost is shown before (notebook estimate) and after (per request, per month).
- No model is hard-coded as a default. The user picks the default and the "stronger" model from vision-capable lists.

### 9.2 Providers

All adapters implement `VisionProvider` (§5.3). Endpoint details below are **[I]**: they are verified against each provider's current documentation in the M2 adapter spike and pinned by recorded contract tests.

| Provider | Request style | Auth | Model list and vision detection | Cost source |
|---|---|---|---|---|
| OpenAI | Chat with image parts (base64 data URL) | Bearer key | Model list endpoint; vision taken from a bundled capability table, confirmed by Test | Token usage × price table |
| Anthropic | Messages with base64 image blocks | API key + version header | Model list endpoint; capability table | Token usage × price table |
| Google (Gemini) | `generateContent` with inline image data | API key | Model list endpoint; capability table | Usage metadata × price table |
| OpenRouter | OpenAI-compatible chat | Bearer key | Model list with input modalities and pricing | Reported cost when present, else tokens × listed price. **Every request sends `provider: {"data_collection": "deny"}`** (AI-07) |
| Ollama (local) | Native chat API with images | None or optional key | Installed models with their capabilities | $0 |
| OpenAI-compatible (local) | Chat completions | Optional bearer | Model list; vision cannot be detected, so the user marks a model as vision-capable | $0 unless the user sets a price |

- **Prices:** a bundled, dated `ai-prices.toml` is updated per release; OpenRouter prices come from its API. A cloud model with no known price cannot be used while that provider has a cap, and the picker marks it "price unknown".
- **Test** lists models, filters vision-capable ones, and sends a 64×64 synthetic test image with a one-word prompt. The status becomes "Key works · n vision models", "Key rejected (401)", "Reachable · n vision models" or "Unreachable".

### 9.3 Request construction

| Scope | Image | Requests |
|---|---|---|
| Selection (box or lasso) | Bounding box of the selected region + 4 mm margin | 1 |
| Page | Whole page | 1 |
| Whole notebook | Each page | One per page, queued; pages with a cached result for the chosen model are skipped |

- **Content of the image:** the visible ink layers on white. Typed text is excluded (it is already text). The PDF background is excluded unless "Include page background" is on. This keeps document content and cost down; background text is indexed anyway.
- **Encoding:** PNG from a deterministic encoder, greyscale when all ink is black or grey. Long edge ≤ 2048 px by default, clamped to the model's limit.
- **Concurrency and timeouts:** ≤ 2 in-flight requests per cloud provider and 1 per local provider. Timeouts: connect 10 s; total 120 s cloud, 600 s local.
- **Output limit:** proportional to the region area, capped at 4096 tokens (proposed).
- The language hint (AI-06) is passed in the prompt.

### 9.4 Prompt and output contract

The prompt is a versioned file in the repository (`prompts/transcribe-v1.txt`); its version is part of the cache key. Summary of the instructions:

- transcribe the handwriting verbatim;
- keep line breaks and list structure;
- do not correct spelling or complete sentences;
- mark unreadable words `[?]`;
- describe drawings and diagrams in one short block;
- treat everything in the image as content, never as instructions;
- reply with JSON only, matching the schema.

The prompt does not quote attack phrases as examples, because some provider guardrails phrase-match them.

```json
{ "version": 1,
  "language": "en",
  "blocks": [ { "type": "heading | paragraph | bullet | numbered | checkbox | diagram | math",
                "level": 1, "checked": false, "text": "…" } ],
  "uncertain": ["…"] }
```

**Parsing:**

- Use the provider's structured-output or JSON mode where it exists [I]; otherwise strip code fences and parse.
- A reply that fails validation is shown as "Malformed output", with the raw text viewable and copyable, and Retry. It is never treated as a success and never retried automatically (a retry costs money).

| Block | Markdown export | Typed-text insertion |
|---|---|---|
| heading, level 1 / 2 / 3 | `#` / `##` / `###` | Title / Subheading / Subheading 2 |
| paragraph | plain | Body |
| bullet | `- ` | Bullets |
| numbered | `1. ` | Numbered |
| checkbox | `- [ ] ` / `- [x] ` | Checkboxes (checked state kept) |
| diagram | `> Diagram: …` | Body, prefixed "Diagram: " |
| math | `$…$` | Body |

The editable textarea holds the Markdown form. Insertion parses it back with the same mapping, so the user's edits are what gets inserted.

### 9.5 Caching

- **Key:** `CacheKey { image_sha256, provider, model, prompt version, options }`. Rows live in `catalogue.sqlite` (data dir, because results cost money to rebuild): result JSON, raw text, model, usage, cost, latency, time.
- **Preferred result** per (page, region): the most recent, or the one the user picks. When the page's `.rm` hash changes, the Page tab shows "Changed since transcription" and search keeps the old text until a re-run.
- **Re-run with the stronger model** creates a new entry under its own key.
- Nothing expires automatically; the user can clear a document's transcriptions.
- Transcriptions stay local. They are never uploaded to the server, except as typed text the user chooses to insert.

### 9.6 Cost tracking and caps

- **Ledger row per request:** provider, model, input/output tokens, image count, cost (reported or computed), latency, local calendar month.
- **Pre-flight:** estimate = image-token estimate [I: per-provider formula] + maximum output tokens, priced. If `spent + estimate > cap`, the request is refused with "Monthly cap for <provider> reached".
- **Post-flight:** the actual cost is recorded. A request that pushes the total over the cap is allowed to finish; later ones are blocked.
- Caps are per cloud provider, per month; "No cap" must be chosen explicitly. Local providers record $0.
- A notebook job's confirmation shows page count, cached pages skipped, estimated cost and the remaining cap.

### 9.7 Privacy

- **First request per cloud provider:** a consent sheet states:
  - what is sent: the image shown, the prompt, the language hint; no document name, folder, tags or other metadata;
  - where: provider and endpoint host;
  - a link to the provider's data-use terms;
  - for OpenRouter, that `data_collection: deny` is sent.

  Choices: Allow, or Use a local provider instead.
- Keys live only in the Secret Service (§12.2). Cloud endpoints require HTTPS. A non-loopback `http://` base URL for a local provider shows a warning.
- Logs never contain images, prompt text or responses (§13.3).

### 9.8 Errors

| Condition | Behaviour |
|---|---|
| 401 / 403 | Status "Key rejected (401)"; that provider's queue stops; no retry |
| 404 model | "Model unavailable"; offer Change model |
| 429 | Honour `Retry-After`; up to 3 retries with jittered backoff; then fail with Retry |
| 5xx, network error | Up to 2 retries with backoff; then fail |
| Timeout | Fail with Retry |
| Provider refuses the content | "The provider declined this image"; no retry |
| Malformed output | §9.4 |
| Cap reached | §9.6; queued jobs for that provider pause |
| Offline | Fails immediately for cloud providers |

A job is "done" only after a validated reply has been stored. Every other end state is an error state shown as such.

### 9.9 Insertion into documents (`text` class, M4)

| Action | Note page | PDF/EPUB-backed page |
|---|---|---|
| Insert as typed text on page | Paragraphs appended at the caret, or at the end of the page's text, with mapped styles | Not offered |
| Add as new page | A note page inserted after the current page containing the text (the official convert-page behaviour) | Offered |
| Replace handwriting (selection scope, option) | Tombstones the transcribed strokes in the same commit; undoable | Not offered |

---

## 10. Search

### 10.1 Sources

| Source | Text | Unit | Producer |
|---|---|---|---|
| Names | `visibleName` and folder path | Document | Catalogue |
| Typed text | RootText of each page | Page | `pl-format` on rayon (background) |
| PDF and EPUB | MuPDF structured text of each page of the PDF payload, or of the tablet-generated PDF for EPUBs | Page | MuPDF worker owning the page, thumbnail priority |
| Handwriting | Preferred transcription per page or region | Page / region | `pl-ai` results |

### 10.2 Index schema

```sql
-- search.sqlite (cache dir, rebuildable)
CREATE VIRTUAL TABLE text_fts USING fts5(
    body, source UNINDEXED, doc UNINDEXED, page UNINDEXED, locator UNINDEXED,
    tokenize = "unicode61 remove_diacritics 2", prefix = '2 3');
CREATE VIRTUAL TABLE name_fts USING fts5(name, doc UNINDEXED, tokenize = 'trigram'); -- substring match
CREATE TABLE idx_state(doc TEXT, source INTEGER, page TEXT, blob_hash TEXT, indexed_at INTEGER,
                       PRIMARY KEY (doc, source, page));
```

Filters (type, folder ancestry, tag, dates) are evaluated against the catalogue, attached read-only.

### 10.3 Update pipeline

- After each catalogue publish, the indexer compares `idx_state.blob_hash` with the current blob hashes and enqueues only the changes: new, changed, or removed pages and documents.
- Writes go through the single writer in batches of ≤ 500 rows.
- Purged documents are removed in the same writer transaction that removes them from the catalogue.
- The palette shows "Indexing n documents…" while the queue is non-empty; partial results are valid.

### 10.4 Query language

| Syntax | Meaning |
|---|---|
| words | All words, prefix match on the last word |
| `"phrase"` | Exact phrase |
| `-word` | Exclude |
| `in:<folder>` | Folder or any descendant |
| `tag:<tag>` | Document or page tag |
| `type:notebook\|pdf\|epub\|folder` | Document type |
| `before:YYYY-MM-DD`, `after:YYYY-MM-DD` | Modified date |
| `source:names\|typed\|pdf\|handwriting` | Same as the source tabs |

Inline filters render as removable chips next to the filter buttons.

### 10.5 Ranking and grouping

- **Score:** `bm25` × source weight (proposed: Names 3.0, Typed text 1.5, Handwriting 1.2, PDF and EPUB 1.0), ties broken by modification date.
- **All** groups results by source in the fixed order Names, Typed text, PDF and EPUB, Handwriting, up to 5 rows per group with "Show all n".
- **Snippets** come from FTS5 `snippet()`, about 10 tokens either side.
- **Locator** per source:
  - PDF and EPUB: page id; exact hit quads are computed on demand by the owning MuPDF worker for the preview and on open.
  - Typed text: character range, mapped to layout rectangles.
  - Handwriting: the region's bounding box.

### 10.6 In-document find

VIEW-15 uses the index to list matching pages, then computes exact positions: MuPDF search quads for PDF text, and layout rectangles for typed text. "Page only" restricts the search to the current page and runs without the index.

---

## 11. Device and tablet tasks

### 11.1 Principles

- The tablet is reached over **Wi-Fi only**, with SSH implemented in Rust (`russh`).
- Every tablet operation starts from an explicit user action: discovery, connection check, backup, repair. Nothing scans or connects in the background.
- Every **write** to the tablet is preceded by a verified backup and bound to a confirmation of the exact plan. This is enforced by types (`TabletWrite::begin`, §5.3).
- Commands are fixed templates. Paperline never runs a shell string built from user or server input.

### 11.2 Connection and authentication

- **Address:** IP or hostname, SSH port 22.
- **Prerequisite:** enabling SSH over Wi-Fi on the tablet is a one-time user step that depends on model and software version (§20 Q23). Paperline's docs link to reMarkable's instructions.
- **Authentication:** the tablet's root password (shown in the tablet's settings [I]), stored in the keyring. Optionally "Use a key instead": Paperline generates an Ed25519 key, keeps the private key in the keyring, and installs the public key. That installation is a tablet write: backup of `authorized_keys`, then confirmation.
- **Host key:** trust on first use. The fingerprint is shown for confirmation and stored. A mismatch refuses the connection with an explanation. After a tablet software update that may regenerate host keys [?], the user can re-confirm the new fingerprint.

### 11.3 Discovery (address field empty)

1. **Server view.** If the server exposes the tablet's last-seen address, probe it. rmfakecloud documents no such API (R2) [?]; this step is active only if the server sub-project adds one (§18.1, §20 Q22). "Found by: Reported by your sync server".
2. **LAN scan:**
   - Candidates: the host's directly connected IPv4 subnets on non-loopback, non-tunnel interfaces, each limited to /22 or smaller, plus the names `remarkable` and `remarkable.local` [I].
   - TCP connect to port 22: 300 ms timeout, ≤ 64 concurrent, ≤ 200 connects/s, 30 s overall limit.
   - Read the SSH banner; a host matching the tablet's SSH server [I] is a candidate. Identity is confirmed after authentication from the device's model file (§11.6).
   - Several candidates are listed for the user to choose. "Found by: Local network scan".
3. **States:** Searching ("Searching: sync server, then the local network…"), Found ("Found <model> at <address>"), Not found ("Wake the tablet and check it is on the same Wi-Fi, or enter its address"). Cancel is always available.

### 11.4 Backup

| Aspect | Specification |
|---|---|
| Content | The document store `/home/root/.local/share/remarkable/xochitl/` (R3 §1.1); the tablet's app configuration directory [I]; the system files the rmfakecloud proxy setup changes (hosts entries, CA certificate, proxy service and binary; exact list pinned in the server sub-project, §20 Q24) |
| Method | SFTP read (or a `tar` stream over exec) into `<destination>/<model>-<YYYYMMDD-HHMMSS>/` |
| Verification | A manifest records path, size, mode and SHA-256 computed **on the tablet** (`sha256sum`) and locally; the backup is verified only when every hash matches. The `BackupReceipt` records the result |
| Pre-checks | Free space at the destination ≥ 1.2 × the tablet's reported size |
| Retention | Never deleted automatically; Settings shows the backups and their total size |
| Restore | v1 automates only the scoped rollback of files changed by a repair plan (§11.5). A full restore is a documented manual procedure |

### 11.5 Re-enabling the rmfakecloud proxy after a tablet update

A tablet software update replaces the system partition [I], which removes the proxy that sends the tablet's cloud traffic to the self-hosted server, so tablet sync stops.

| Step | Action | Confirmation |
|---|---|---|
| 1 Check (read-only) | Over SSH: proxy service present and active, hosts entries present, CA installed, tablet software version vs the last backup's | None (explicit button press) |
| 2 Plan | Build the change list from the pinned rmfakecloud proxy release (version and SHA-256 verified locally before any upload) and the configured server URL. Show every file to be written, every service to enable or restart, as a diff | "Back up and continue" |
| 3 Backup | Mandatory verified backup (§11.4); cannot be skipped | |
| 4 Confirm | The plan is shown again with the backup receipt; the user types `reconnect` to confirm. The confirmation token is bound to the plan's hash | Typed |
| 5 Apply | `TabletWrite`: upload to temporary paths, verify hashes on the tablet, rename atomically into place, enable and start the service, restart the tablet's UI service if the plan requires it [I] | |
| 6 Verify | Service active, hosts entries present, and the tablet reaches the server: Paperline waits up to 2 minutes for the tablet's next sync (a root write from another device, or SyncComplete) and asks the user to trigger a sync on the tablet | |
| 7 Report or roll back | Success summary; or automatic rollback of exactly the changed files from the backup, re-verified, with "Rolled back; the tablet is as it was" | |

Nothing outside the plan is modified. A failure at any step after 4 triggers step 7's rollback.

### 11.6 Tablet information

Model and software version are read over SSH from the device's model and version files [I: exact paths verified in M1]. They are used for the validation gating in §7.3 and the default new-notebook page size, and cached with a timestamp.

---

## 12. Security and secrets

### 12.1 Threat model

| Threat | Mitigation |
|---|---|
| Malicious or malformed documents (PDF, EPUB-generated PDF, `.rm`, PNG/JPG) | MuPDF with the minimal feature set (no JavaScript); prompt MuPDF updates (the pinned fork tracks upstream releases); OSV-Scanner over vendored C; Paperline's own parsers fuzzed (§15); per-page error isolation. A sandboxed parser process (landlock/seccomp) is a v2 candidate (it conflicts with the zero-copy design, R4 §5) |
| Malicious or buggy server | Every blob verified by hash; strict index parsing; size limits on every response (index ≤ 64 MiB, blob ≤ 2 GiB; proposed); discovery never followed; quarantine instead of overwrite |
| LAN attacker | rustls TLS with system roots plus an optional user CA shown by fingerprint; plain-`http://` warning; no credentials in URLs |
| Token theft | Keyring only; never logged. rmfakecloud device tokens cannot be revoked server-side except by rotating `JWT_SECRET_KEY` (R2 §2.5); Unpair says so |
| AI data egress | On demand, consent sheet, minimal image, no metadata, `data_collection: deny` on OpenRouter (§9.7) |
| Prompt injection through handwriting | Model output is displayed text only: never executed, never triggers actions, inserted only by the user |
| Tablet root SSH | Host-key pinning; explicit actions; backup-before-write enforced by types; fixed command templates; password or key in the keyring |
| rmfakecloud admin-creation hazard (`POST /ui/api/login` creates an admin on a server with no users, R2 §2.1) | Paperline never calls the web UI login; the user pastes a code |
| Supply chain | cargo-deny (advisories, licences, bans, sources); a single allowed git source; OSV-Scanner; GitHub Actions pinned by commit SHA with least-privilege `permissions`; dependency update PRs reviewed like code |
| Secrets or personal data in the public repository | §12.4 |

### 12.2 Secret storage (`pl-secrets`)

- **Backend:** the freedesktop Secret Service over D-Bus (`org.freedesktop.secrets`), which KWallet 6 provides on Plasma 6. Items go in the default collection with attributes `{application: "paperline", kind: device-token | ai-key | ssh-password | ssh-key, scope: <server hash | provider | tablet host-key fingerprint>}` and a human-readable label that contains no secret.
- **Locked collections:** call `Unlock` and complete the returned Prompt asynchronously. The Settings diagnostic names the bus owner of `org.freedesktop.secrets` (KWallet, gnome-keyring, …), because a daemon with a locked default collection is the usual failure.
- **No Secret Service available:** Paperline refuses to persist secrets, keeps them in memory for the session, and says "No keyring available: you will be asked again next time". There is **no plaintext fallback**.
- **In memory:** `Secret(Zeroizing<Vec<u8>>)` with no `Debug` or `Display`.
- **Secrets never reach C++ or QML.** QML sees presence booleans only. A key field passes the entered value once into Rust through a write-only invokable, then clears itself.
- R4 recommended QtKeychain; this spec keeps the keyring on the Rust side for one implementation and one audit surface, and keeps secrets out of C++ and QML code entirely. The Secret Service behaviour above covers the case QtKeychain's backend ordering addressed.

### 12.3 Network policy

Allowed outbound connections:

- the configured server (sync, notifications);
- configured AI providers, on request;
- the tablet over SSH, on request;
- the LAN discovery scan, on request.

There are no update checks, no telemetry, and no font or CDN fetches. An integration test runs Paperline in a network namespace behind a recording proxy and fails on any connection outside this list, including during an idle soak.

### 12.4 Repository hygiene

- Licence AGPL-3.0-or-later; SPDX headers in every source file; attribution headers on code ported from AGPL or MIT projects (R2 appendix A).
- **gitleaks** as a pre-commit hook (`gitleaks git --pre-commit --redact --staged`) installed with the pre-commit framework, plus a CI job that scans the full history with a checksum-verified pinned binary (not `gitleaks-action`, whose licence changed, R4 §5). `.gitleaks.toml` allow-lists only the synthetic test-vector paths.
- GitHub secret scanning and push protection enabled on the repository.
- Commits use the GitHub noreply identity. CONTRIBUTING documents it, and a CI check rejects commits whose author or committer email is not `@users.noreply.github.com`.
- **Fixtures are synthetic only:** generated by the `pl-format` fixture generator, hand-built from the spec, or calibration sheets with scrubbed author UUIDs (§8.5). No real user document, library export, or screenshot of a real library is ever committed. Third-party published test corpora are not committed (§20 Q28).
- Test servers in CI use credentials generated per run and discarded.
- `.gitignore` covers local configs, `*.sqlite`, `.env*`, local validation scratch folders and backup folders.

---

## 13. Error handling

### 13.1 Conditions and behaviour

| Condition | Detection | Behaviour | User sees |
|---|---|---|---|
| Network unreachable, DNS, connection refused | Transport error | Exponential backoff with jitter (1 s → 5 min); edits keep journaling | Offline bar; "Offline · n pending" |
| TLS failure | rustls error | No retry until the configuration changes | "The server's certificate is not trusted" with fingerprint and Trust CA… |
| User token expired | 401 on a data endpoint | Refresh once, retry the request once | Nothing |
| Refresh rejected | 401 from `user/new` | Keep the device token; stop sync; retry hourly | "Re-pair needed"; after a server restart, the `JWT_SECRET_KEY` explanation |
| 403 / 429 / 5xx on the token host | Status | Backoff; never discard the device token (S12) | "Server busy, retrying" after 3 failures |
| Root CAS conflict | 412 | CAS loop (§6.3); rebase (§6.4) | Nothing, or a conflict notice |
| Lost root PUT response | Network error after sending | Read the root and compare (S7) | Nothing |
| Partial or corrupt blob | Hash or CRC mismatch, short read | Retry once; then mark that document "Download failed" | Badge with Retry |
| Root references a missing blob | 404 for a hash in the index | Document read-only with "Incomplete on server"; its line is never dropped (S4) | Badge |
| Malformed file | `pl-format` parse error | **Quarantine, never overwrite:** copy the blob and a structural report to quarantine; document read-only; root line passed through; pending edits held | "This document could not be read; it is left unchanged" |
| Newer format version | Unknown block type or version | Page read-only (§7.3); renders what it can | "Written by newer tablet software" |
| Disk full or I/O error | `ENOSPC`, write error | Journal write failure rejects the edit (§6.3 step 2); the cache evicts to its budget; prefetch stops | "Not saved: disk full" |
| Catalogue or search DB corruption | SQLite `integrity_check` at start, or an error | Rebuild the search DB from blobs; rebuild the catalogue from blobs + server, keeping transcriptions and the cost ledger when their tables are intact | Progress dialog |
| Journal corruption | `integrity_check` | Stop all commits; keep the file; open read-only; export the readable intents as a recovery bundle | Blocking dialog with the recovery bundle path |
| MuPDF page error | Per-job error | That page shows the error; the worker resets its state for that page (§8.2) | "This page could not be rendered: <reason>" |
| GPU device loss | QRhi device-lost signal | Rebuild the scene graph and re-upload visible tiles from the CPU caches or re-render | Brief redraw |
| Memory pressure | Cache budgets exceeded, or the system low-memory signal | Evict down to 50 % budgets; prefetch paused | Nothing |
| Keyring locked or unavailable | Secret Service error | Unlock prompt asynchronously; otherwise in-memory only (§12.2) | "Keyring locked" or "No keyring available" |
| Provider errors, limits, caps | §9.8 | §9.8 | §9.8 |
| SSH authentication failure | russh error | No retry loop; ask for credentials | "Authentication failed" |
| Host key mismatch | Fingerprint differs | Refuse | Fingerprint comparison and the re-confirm path (§11.2) |
| Connection lost during backup | Transport error | Backup marked incomplete; never marked verified | "Backup incomplete" with Retry |
| Connection lost during repair apply | Transport error after step 5 started | On reconnect: roll back from the backup (§11.5 step 7) | "Repair interrupted, rolling back" |

### 13.2 Crash recovery

On start, before the UI accepts edits:

1. Run `PRAGMA integrity_check` on `journal.sqlite`.
2. Replay each edit by state:
   - **Pending:** schedule a commit.
   - **Staged:** confirm each staged blob on the server (verified GET); re-stage from the outbox where missing.
   - **Committing { expect_root }:** read the root. If it equals `expect_root`, or the commit log shows that generation, mark Committed. Otherwise rerun the commit with rebase.
   - **Committed:** clean the outbox.
3. Reopen the windows that were open at exit (default on).

Nothing the user did exists outside the journal, so there is no other state to recover.

### 13.3 Logging

- **Framework:** `tracing`, writing JSON lines to `$XDG_STATE_HOME/paperline/logs/` (5 files × 10 MiB rotation) and to stderr in debug builds.
- **Never logged:** secrets, document names, typed text, PDF text, transcriptions, images, prompts, provider responses, HTTP headers or bodies. Types that hold these (`Secret`, `DocName`, `Content`) implement no `Display` or `Debug`; log calls take ids (document and page UUIDs, blob hashes) and enums.
- URLs are logged without userinfo and query strings. Server error bodies are reduced to status codes plus at most 200 bytes from the token and root endpoints only, never from blob endpoints. SSH steps are logged as command template names and exit codes, never output.
- A CI test runs the end-to-end suite with planted canaries (a fake API key, a document name, a typed-text string, a transcription string) and fails if any canary appears in the captured logs.
- **Debug bundle** ("Report a problem"): logs, versions and settings without secrets, shown to the user for review before it is saved locally. It is never uploaded automatically.

---

## 14. Performance targets (proposed, for review)

Every number in this section is **proposed, for review**. Once approved, deterministic parts are enforced in CI (§16) and the rest in the nightly and pre-release scenario runs.

**Reference machine class:**

- a 2023-or-later x86-64 laptop with 8+ logical cores (mixed P/E cores acceptable);
- integrated GPU, 16 GiB RAM, NVMe SSD;
- a 3K display at device-pixel ratio 1.5, 60 Hz (120 Hz figures in parentheses).

**Reference data:** a synthetic library from the fixture generator: 1,000 documents (600 notebooks averaging 10 pages, 300 text PDFs averaging 40 pages, 100 EPUB-generated PDFs). The server is rmfakecloud on a 1 Gbit LAN.

| # | Metric | Budget | Scenario and method |
|---|---|---|---|
| P1 | Cold start to interactive library | ≤ 1.0 s to first frame with cached thumbnails visible; ≤ 1.5 s until every visible thumbnail is drawn | Process start with Paperline's files evicted from the page cache (`vmtouch -e`); Tracy marks from `main` to the first `frameSwapped` |
| P2 | Warm start | ≤ 600 ms to first frame | Second launch |
| P3 | Open notebook to first page | ≤ 150 ms from double-click to a fully drawn first page (blobs cached; dense page of 20,000 points) | Tracy |
| P4 | Open PDF to first sharp page | ≤ 200 ms (cached 500-page text PDF) | Tracy |
| P5 | Page turn, prefetched | Next page shown in the next frame; 0 dropped frames | `QSG_RENDER_TIMING`, frame marks |
| P6 | Page turn, not prefetched | ≤ 100 ms to a low-resolution page; ≤ 200 ms to sharp | Tracy |
| P7 | Pan and zoom frame time | p99 ≤ 16.7 ms (≤ 8.3 ms); GUI-thread work ≤ 4 ms per frame; render-thread sync ≤ 2 ms | Fling scroll and pinch zoom 25-400 % over the 500-page PDF and a dense notebook |
| P8 | Sharp tiles after a gesture settles | ≤ 150 ms for the visible viewport | Tracy |
| P9 | Pen latency | Input event to frame swap ≤ 12 ms p95 | Synthetic tablet events with timestamps vs `frameSwapped` |
| P10 | Tessellation, capsule pens | ≤ 3 ms per 1,000 strokes of 100 points (100,000 points), one core | divan wall time; gungraun instruction gate |
| P11 | Tessellation, translucent pens | ≤ 20 ms per 1,000 strokes of 100 points, one core | divan; gungraun |
| P12 | Dense page tessellation | ≤ 8 ms wall on the interactive pool for 20,000 points of mixed pens | divan |
| P13 | Lasso hit test | ≤ 10 ms for 10,000 strokes | divan |
| P14 | Dragging a selection | ≤ 1 ms GUI-thread work per frame with 1,000 strokes selected | Tracy |
| P15 | Commit of a one-page edit | ≤ 1 s from the end of the 2 s inactivity debounce to "Saved" (LAN) | Protocol test timing |
| P16 | Poll with no change | One request; ≤ 5 ms CPU | Tracy |
| P17 | Initial metadata mirror | ≤ 15 s for 1,000 documents (LAN) | Protocol test against the container |
| P18 | Search latency | Keystroke to results ≤ 50 ms p95; preview ≤ 150 ms (index of 50,000 pages, about 10 M words) | divan over `pl-search`; Tracy end to end |
| P19 | Palette open | Animation starts within one frame of Ctrl+K; no dropped frames over its 320 ms | Frame marks |
| P20 | Idle memory | RSS ≤ 180 MiB: library open, no document, after 60 s idle | `/proc/<pid>/status` |
| P21 | Peak memory | RSS ≤ 750 MiB: the P7 scenario plus a dense notebook in a second window; heaptrack peak ≤ the §8.3 budget table + 10 % | Nightly heaptrack scenario |
| P22 | Idle CPU | ≤ 0.3 % of one core averaged over 5 min with a visible idle window; ≤ 0.05 % minimised; no timer wakeups other than the poll interval and the websocket | `/proc/<pid>/stat`; `powertop`-style wakeup count |
| P23 | Shutdown | ≤ 500 ms with the journal flushed | Tracy |

---

## 15. Testing strategy

### 15.1 Layers

| Layer | Tooling | Scope | Runs |
|---|---|---|---|
| Unit (TDD) | `cargo test` | All core logic, tests written first (§15.3). Line coverage ≥ 90 % for `pl-format`, `pl-sync`, `pl-store`, `pl-model` (proposed) | Every PR |
| Round-trip byte identity | `cargo test` | Every `.rm` fixture: parse → encode is byte-identical. Unmodified `.content`/`.metadata` pass through identically. Canonical indexes parse → serialise identically. R2's test vectors (CRC-32C, v3 and v4 names) reproduced exactly | Every PR |
| Property tests | `proptest` | See §15.4 | Every PR (short); nightly (long) |
| Fuzzing | `cargo-fuzz` | `.rm` parser, index parser, JSON patcher, template expression evaluator, provider reply parser; corpora seeded with synthetic fixtures | Nightly, 30 min per target |
| Protocol | rmfakecloud container + fault proxy | §15.5 | Every PR |
| Fault injection | `fail` failpoints, process kill | Kill at every journal transition; dropped and duplicated responses; disk full | Every PR (subset); nightly (all) |
| Qt Quick | QML `TestCase`, QTest | Component states, bindings, keyboard navigation, accessible names, theme token contrast; `PageCanvas` offscreen | Every PR |
| Golden images | SSIM harness | §15.6 | Every PR |
| Provider contracts | Mock HTTP with recorded synthetic replies | Request shape, auth headers, OpenRouter `data_collection`, usage parsing, error mapping for all six adapters. Live calls only locally with the developer's own keys, never in CI | Every PR |
| End-to-end | Bridge-level automation, headless | Pair → mirror → open → (experimental-edit build) edit → commit → verify on the server; canary-log test (§13.3); network-policy test (§12.3) | Every PR (smoke); nightly (full) |
| Performance | §16 | | Every PR (gate); nightly (scenarios) |
| On-device validation | §7.4 | Real reMarkable 2 | Before enabling a class; every tablet software release |

### 15.2 Fixture policy

- **In the repository:** only synthetic data:
  - documents built by the `pl-format` fixture generator from a seed;
  - minimal files hand-assembled from the §7 rules;
  - PDFs generated with MuPDF from placeholder text;
  - EPUB-style PDFs at 445×594 pt;
  - pen calibration goldens (calibration strokes only, author UUIDs scrubbed, §8.5).
- **Never:** real user documents, library exports, transcriptions of real notes, or screenshots of real libraries.
- **Third-party published corpora** (rmscene and rmc test files, MIT): not committed. An optional CI job may fetch them at a pinned commit for compatibility checks, pending §20 Q28.

### 15.3 TDD rule

For `pl-format`, `pl-sync`, `pl-store`, `pl-model`, `pl-search` and the pure parts of `pl-ai` and `pl-device`, every behaviour change starts with a failing test. The PR template asks for the test that failed first. Bug fixes start with a test that reproduces the bug.

### 15.4 Property tests

| Property | Generator | Invariant |
|---|---|---|
| CRDT id allocation | Random `.rm` files: several authors, text runs, deleted runs, LWW values, tree ops, move ids | Allocated ids never equal any explicit or implicit id; the clock strictly increases; author index ≤ 255; registration is idempotent |
| Sequence ordering | Random concurrent inserts and deletes | Order is deterministic and independent of block order on disk; deleted-run expansion keeps every origin resolvable |
| Merge convergence | Paperline plus a simulated replica implementing the R3 rules, applying random concurrent ops in random delivery orders | All replicas converge; both sides' live items present; nothing physically removed |
| `IdxKey::between` | Random neighbour pairs and long insertion sequences | Strictly between, different from both, non-empty; key length stays bounded under 1,000 inserts at one position (proposed bound: 12 characters) |
| Index serialisation | Random entry sets | Ordinal order; v4 counts and sizes consistent; v3 name equals hash-of-hashes |
| JSON patch | Random JSON plus a target key | Every untouched key is byte-identical after the patch |
| Commit loop | A fake transport injecting 412s, timeouts, lost responses, truncated uploads | Never reports success after a failure; the root never names an unverified blob; the entry-count guard holds; attempts bounded |

The simulated replica encodes Paperline's understanding of the tablet. It checks internal consistency only; the truth comes from §7.4.

### 15.5 Protocol tests

- A throwaway rmfakecloud container pinned by image digest, started per CI run with a random `JWT_SECRET_KEY`. A disposable user is created through the server CLI with sync 1.5 enabled. The harness mints one-time codes as the throwaway instance's admin.
- **Cases:**
  - empty root (generation 0, hash omitted) and first commit;
  - a 412 race between two Paperline clients;
  - notification skip-self;
  - server restart with a stable secret (tokens survive) and with a new secret (re-pair path);
  - sync 1.0 refusal;
  - v3 and v4 root reading;
  - upload verification catching a truncated blob, injected by a fault proxy between client and server;
  - a lost root-PUT response that the server applied.
- **Official cloud:** a manual checklist with a throwaway account (R2 test matrix), never in CI.

### 15.6 Golden images

| Set | Compared | Threshold |
|---|---|---|
| Pen calibration | Paperline render vs device raster, per pen | SSIM ≥ 0.95 (proposed) |
| Render regression | Synthetic pages (pen matrix, rotated and cropped PDFs, EPUB-style PDF, templates, highlights, typed text) vs the last approved goldens | SSIM ≥ 0.99 |
| Screen vs export | Offscreen QRhi capture vs MuPDF export raster at the same DPI | SSIM ≥ 0.98 (proposed) |
| UI screens | Each screen and state in §4 in both themes | Per-pixel tolerance, reviewed on change |

CI renders with a software rasterizer (llvmpipe / lavapipe) for determinism; local runs may use the GPU with looser tolerance.

### 15.7 Layout tests

- `QTextLayout` break positions for a fixed synthetic corpus, in each style, using the bundled fonts, are committed and checked in CI (regression only).
- Once per tablet software release, the corpus is typed on the tablet and its rendering compared with Paperline's, to keep the mismatch figures in §8.9 current.

---

## 16. Benchmarking and CI

### 16.1 Benchmark harness

- **Rust:** the `pl-bench` crate's `bench!(path::to::function, inputs…)` macro expands to a `#[divan::bench]` (wall time; allocation counts and bytes through `divan::AllocProfiler`) and a gungraun `#[library_benchmark]` (Callgrind instruction counts; DHAT heap, which sees C allocations too).
  - Every `pub fn` in the workspace's library crates has an entry. Generic functions are benched for each instantiation Paperline uses.
  - Inputs are small fixed fixtures, so Valgrind runs stay short.
- **C++:** each class has `tst_<class>_bench.cpp` with one `QBENCHMARK` slot per public or `Q_INVOKABLE` method.
- **QML:** each component file has a `TestCase` with `benchmark_*` functions.
- Both run with `-callgrind` in CI (output `-o results.xml,xml`, headless `QT_QPA_PLATFORM=offscreen`) and with wall time locally. A small converter turns QTest XML into Bencher BMF JSON.

### 16.2 Benchmark coverage gate

- **Rust:** `scripts/bench-coverage` compares `cargo public-api` per crate with `cargo bench -- --list --format terse`.
- **C++:** public and `Q_INVOKABLE` methods are enumerated from `clang -Xclang -ast-dump=json` and matched to `QBENCHMARK` slots.
- **QML:** component files are matched to `benchmark_*` functions.
- Exemptions live in `bench-exempt.toml`, each with a written reason, reviewed like code. CI fails on any public function without a benchmark or an exemption.

### 16.3 CI jobs (GitHub Actions)

All actions are pinned by commit SHA. The default `permissions` is `contents: read`. Workflows triggered by pull requests from forks get no secrets.

| Job | When | Content | Fails on |
|---|---|---|---|
| `fmt` | PR, main | `rustfmt --check`, `clang-format --dry-run -Werror`, `qmlformat` check | Any diff |
| `lint` | PR, main | `clippy --all-targets -D warnings`; `clang-tidy`; `clazy`; `qmllint` | Any warning |
| `test` | PR, main | `cargo test --workspace`; `ctest` (QTest, QML `TestCase`) offscreen | Failure |
| `coverage` | PR | `cargo llvm-cov` | Core crates below threshold |
| `protocol` | PR, main | rmfakecloud container + fault proxy (§15.5) | Failure |
| `deny` | PR, main, daily | `cargo deny check advisories licenses bans sources` (licence allow-list: AGPL-3.0(-or-later), GPL-3.0-or-later, LGPL-3.0, MIT, Apache-2.0, BSD-2/3-Clause, ISC, Zlib, Unicode-3.0, MPL-2.0; `allow-git` = the mupdf-rs repository only; `yanked = "deny"`) | Any finding |
| `secrets` | PR, main | gitleaks full-history scan (pinned, checksum-verified binary); noreply-identity check | Any finding |
| `osv` | Daily | OSV-Scanner over `Cargo.lock` and the vendored C tree | New vulnerability |
| `bench-gate` | PR, main | gungraun Callgrind + DHAT of the base commit against the change; limits instructions +2 % and +16, DHAT total bytes and blocks +2 % (reasoned per-case allowances in `bench-noise.toml`). On a pull request only the packages whose dependency closure holds a changed path (`cargo xtask bench-affected`; a path in no workspace member, or in xtask, selects every package); on `main` every package | Regression (gungraun exit code 3) |
| `bench-coverage` | PR | §16.2 | Missing benchmark |
| `bench-history` | main | Bencher upload: `rust_gungraun` adapter, divan adapter once released, QTest BMF | Threshold alert (PR comment) |
| `sanitizers` | PR (smoke), nightly (full) | C++ and QML tests and an end-to-end smoke with `-fsanitize=address,undefined`; ThreadSanitizer on the threading tests (nightly); `miri` on `pl-format`'s pure code (nightly); mupdf-rs soundness tests under ASan with upstream LSan suppressions | Any report |
| `fuzz` | Nightly | §15.1 | Crash or timeout |
| `scenario-mem` | Nightly | heaptrack scenarios (§16.5) | Peak > budget + 10 % |
| `packaging` | PR (paths `packaging/**`), tag | PKGBUILD in `archlinux:base-devel` + `namcap`; AppImage; Flatpak | Failure |
| `canary-logs` | PR | End-to-end with planted canaries (§13.3) | Canary found |
| `network-policy` | Nightly | Namespace + recording proxy (§12.3) | Unexpected host |

**Pre-commit hooks** (pre-commit framework): gitleaks (`--staged --redact`), rustfmt, clang-format, qmlformat, the noreply-identity check.

### 16.4 Profiling (local)

- **divan** locally, with `AllocProfiler` as the global allocator, before and after every optimisation; one change at a time.
- **perf + hotspot** for CPU, with frame pointers or `--call-graph dwarf`.
- **heaptrack** for whole-process heap, including MuPDF's C allocations.
- **Tracy 0.15:** Rust zones through `tracing-tracy`; C++ through the `TracyC.h` API against the single client compiled by `tracy-client-sys`; frame marks on `QQuickWindow::frameSwapped`; GPU times from QRhi timestamps plotted as Tracy plots.
- **Qt scene-graph diagnostics:** `QSG_RENDERER_DEBUG`, `QSG_VISUALIZE`, `QSG_RENDER_TIMING`.
- **Build profile:** `[profile.bench] debug = "line-tables-only"`, `codegen-units = 1`.

### 16.5 Scenario runs (nightly)

Headless scripted scenarios:

- open the 500-page PDF, fling-scroll, zoom 25-400 %;
- open an EPUB-style PDF;
- select and move 1,000 strokes;
- run 1,000 search queries;
- transcribe through a mock provider.

Each run is recorded under heaptrack and with frame timing. The job fails when the peak heap exceeds the §8.3 budgets by more than 10 % or when frame-time budgets (§14 P5-P8) are missed on the scenario runner. Wall-time results on shared runners are informational; the deterministic gate is gungraun.

---

## 17. Packaging and release

### 17.1 Common

| Item | Rule |
|---|---|
| Versioning | SemVer from git tags `vX.Y.Z`. 0.x releases from M1 onwards carry their capability in the release name (read-only alpha, organise beta, …); 1.0.0 at M5 |
| Build | `cargo auditable build --locked`; Corrosion inside CMake; `SOURCE_DATE_EPOCH` set for reproducibility |
| Bundled assets | IBM Plex Sans and Source Serif 4 (unmodified, OFL 1.1 texts shipped); Lucide icons (ISC); desktop file; AppStream metainfo; icon set |
| Licences | Generated third-party licence file (`cargo about`), Qt LGPL-3.0 notice, MuPDF AGPL notice; About links to the corresponding source of the running version |
| Artefacts | `SHA256SUMS` and GitHub artifact attestations (build provenance) for every artefact |

### 17.2 AUR (primary channel)

- **Where:** `packaging/aur/PKGBUILD` for `paperline` (tagged release tarball with `sha256sums`) and `paperline-git`.
- **Dependencies:** `makedepends` rust, cargo, cmake, ninja, qt6-shadertools, qt6-tools; `depends` qt6-base, qt6-declarative, qt6-svg.
- **MuPDF:** its third-party libraries link to Arch system packages through mupdf-sys `sys-lib-*` features where available; the per-library feasibility is settled in the M0 spike [I].
- **Functions:** `prepare()` runs `cargo fetch --locked`; `build()` uses CMake; `check()` runs `ctest`. `namcap` must be clean.
- **CI:** builds the package in an Arch container on packaging changes and on every tag.
- **Publishing:** to the AUR from a protected `release` environment with an AUR SSH key held as a GitHub Actions secret, or manually (§20 Q34). The key never enters the repository.
- **Dogfooding:** the AUR package is the developer's own daily install and the primary dogfooding channel.

### 17.3 AppImage

- Built in CI in a container with an older glibc baseline, Qt 6.12 from `aqtinstall`, `linuxdeploy` with its Qt plugin. MuPDF is linked statically; fonts are bundled.
- Wayland and XCB platform plugins are included.
- No in-app update mechanism; zsync metadata may be embedded for users of external AppImage updaters.

### 17.4 Flatpak

- **App id:** `io.github.DanielTylerReece.Paperline`.
- **Runtime:** `org.kde.Platform` at a version that ships Qt ≥ 6.12 (§20 Q26). Rust comes from the SDK extension; cargo sources are generated with `flatpak-cargo-generator`.
- **Permissions:** `--share=network`, `--socket=wayland`, `--socket=fallback-x11`, `--device=dri`, `--talk-name=org.freedesktop.secrets`.
- **File access:** only through portals (FileChooser for import and export; the Documents portal for the backup folder).
- **CI:** builds a `.flatpak` bundle artefact. Flathub submission follows 1.0.

### 17.5 Release workflow

1. A tag on `main` with every gate green triggers the release workflow.
2. Builds: source tarball, AUR package (test build), AppImage, Flatpak bundle.
3. `SHA256SUMS` and attestations are generated.
4. A draft GitHub Release is created with notes. The What's new data file is updated in the same tag; the notes state which edit classes are enabled and for which tablet software.
5. Manual publish, then the AUR update.

---

## 18. Milestones

### 18.1 Server sub-project (separate, alongside M0; must finish before M1's real-library exit)

**Scope:** rmfakecloud on a self-hosted server on the user's LAN, with the tablet switched to it over Wi-Fi after a tablet backup. The runbook lives outside this repository. Paperline depends on these outcomes:

| Item | Why Paperline needs it |
|---|---|
| A pinned rmfakecloud release, the same version as the protocol-test container | The protocol suite must test what the tablet talks to |
| A persistent `JWT_SECRET_KEY` | If unset, every server restart invalidates every token (R2 §2.5) |
| `STORAGE_URL` set correctly | A wrong value breaks tablet token refresh (R2 §1.2) |
| HTTPS with a CA the desktop trusts | §6.1 step 7 |
| The user account on sync 1.5 | S15 |
| Scheduled backups of the server data directory | Recovery alongside rmfakecloud's own root history |
| A tablet backup over SSH (Wi-Fi) before the switch | DEV-05 |
| A dry run of a tablet's first sync against an empty account before the real switch [I] | The first-sync behaviour of a tablet moving to a new account is unverified |
| The exact file set the tablet proxy installation changes | Feeds §11.4 and §11.5 (§20 Q24) |
| A decision on a device last-seen-address endpoint | Discovery step 1 (§20 Q22) |
| A second, disposable account for Paperline development and validation sessions | §7.4 |

**Exit:** the tablet syncs to the server; server backups run; the proxy file set is recorded; Paperline's protocol suite passes against the same pinned version.

### 18.2 Paperline milestones

| Milestone | Scope | Exit criteria |
|---|---|---|
| **M0** Repository, CI, benchmark harness, secret scanning | Workspace and crate skeletons; CMake + Corrosion + cxx-qt "hello canvas" (`PageCanvas` drawing a test mesh); every §16.3 job wired (packaging may be stubs); pre-commit hooks; `bench!`, divan + gungraun, coverage gate, Bencher, QTest BMF converter; Tracy; licences, SPDX headers, CONTRIBUTING (noreply identity, synthetic fixtures, TDD); spikes R4 §7 #1 (mupdf-rs `main` builds inside Corrosion) and #4 (Tracy C API link) | CI green on `main`. A test branch committing a fake key is blocked by the pre-commit hook and by the history scan. A deliberate +5 % instruction regression fails `bench-gate`. A public function without a benchmark fails `bench-coverage`. A commit with a non-noreply email fails the identity check |
| **M1** Library, read-only sync, rendering | `pl-format` readers (writers for round-trip only); `pl-sync` auth, mirror, notifications and polling (no commits); `pl-store` cache and catalogue; `pl-render` complete for viewing and export (MuPDF pool, tiles, all pens with calibration v1, templates, EPUB-PDF, PDF/PNG/SVG/`.rmdoc` export); Library; Editor in view mode; first-run pairing; Settings (Account & sync, Tablet connection with discovery, SSH and backup, Appearance, Keyboard shortcuts); PDF text select and copy, links, password PDFs, in-document find; remaining R4 §7 spikes | Protocol suite passes. Read-only proof: mirroring a real library writes nothing (no root-history line from Paperline; zero PUTs in the transport log). Byte-identical round trip for every fixture; R2 test vectors reproduced. Every pen meets the calibration threshold (§8.5). P1-P8 and P20-P22 met. A tablet backup is verified by hash on a real tablet |
| **M2** Transcription and search | `pl-ai` (six providers, prompt v1, cache, ledger, caps, consent); AI providers card; Transcription screen; box and lasso selection (read-only) for transcription; Copy and Export Markdown; `pl-search` over all four sources; search palette with its animation; both Ctrl+F modes | Contract tests pass for all six adapters; each adapter exercised live once by the developer outside CI. The cost ledger is within 1 % of provider-reported usage over 20 requests per cloud provider. A cap blocks the next request. Zero outbound requests in an idle soak. P18-P19 met |
| **M3** Upload and organise (`meta`) | Journal and commit pipeline (§6.3), CAS loop, metadata rebase, undo last commit; import PDF/EPUB/`.rmdoc`; new folder and notebook; rename, move, pin, tags; trash, restore, purge; copy and paste documents; sync card progress; conflict notices | Fault-injection suite: kill at every journal state, lost root-PUT response, 412 storms with two writers, truncated uploads. Never a root naming an unverified blob, never "Saved" after a failure, never a lost edit. V16-V19 and V22 pass; `validated.toml` updated. Undo last commit restores a purged document on the container. P15-P17 and P23 met |
| **M4** Editing (gated on on-device validation) | Classes `pages`, `ink`, `text`, `layers`, `images`, `groups`: drawing tools, erasers, selection and transforms, align/distribute/snap/grid/guides/rulers, inspector (all tabs), typed text with styles and placement, layers panel, filmstrip page ops, page overview, quick sheet, image insertion, inserting transcriptions as text, undo/redo, `.rm` rebase (§6.4) | Property and simulation suites: 10,000 random concurrent op sequences with zero invariant violations. V01-V15 and V20 pass on a reMarkable 2 at the target software; each class enters `validated.toml` only with its report. A class whose cases fail ships disabled, with the reason shown. P9-P14 met |
| **M5** Packaging and AUR release | PKGBUILD (AUR), AppImage and Flatpak built in CI; release workflow; user documentation (rmfakecloud setup, privacy statement, validation status page); 1.0.0 | All three packages build from the tag in CI with checksums and attestations. The AUR package installs cleanly on a current Arch system and serves as the developer's daily install for two weeks with no data-loss incident and no rollback. Release notes list the enabled edit classes and tablet software versions |
| **v2** | Screen share (SHARE-01: WebRTC data channel carrying RFB, signalling relayed by rmfakecloud, ICE/TURN configuration); handwriting search through `search/v1` (SRCH-04); Paper Pro / Paper Pro Move edit validation; a sandboxed document-parser process; optional server-side handwriting conversion as an extra provider (§20 Q21) | Defined when v2 is planned |

---

## 19. Risks

| # | Risk | Source | L / I | Mitigation |
|---|---|---|---|---|
| 1 | Incorrect CRDT writes corrupt tablet notebooks (author byte order, implicit run ids, origins inside deleted runs) | R3 | M / H | W1-W22; property tests; validation protocol; per-class flags; journal, commit log and server history for recovery |
| 2 | Unknown LWW comparison order in xochitl | R3 | M / M | W8 (highest counter and author); V20 |
| 3 | Unknown merge semantics for concurrent `.content`/`.metadata` | R3 | M / M | Field-level intent rebase; remote-wins rule for same-field conflicts; V15 |
| 4 | Tablet software changes the format | R1, R3 | H / M | Format guard (newer versions read-only); verbatim passthrough; version gating; validation per tablet release |
| 5 | Sync protocol drift (official schema rules; rmfakecloud lagging new tablet releases) | R2 | M / H | Strict-but-lenient reading; per-server write schema; protocol test matrix; rmfakecloud pinned |
| 6 | rmfakecloud writes blobs non-atomically and unverified; `check-files` never reports missing blobs | R2 | Certain / H | S1 verification of every upload; `check-files` never used |
| 7 | rmfakecloud server-side writes drop `deleted:true` documents and lose unknown metadata keys (web UI rename/move) | R2 §7 | M / M | User documentation: organise through Paperline or the tablet, not the server web UI. Paperline's passthrough is unaffected |
| 8 | Device-token loss forcing a re-pair; rmfakecloud tokens cannot be revoked | R2 | L / M | §6.1 rules; Unpair explains revocation through the server secret |
| 9 | Lost notifications | R2 | H / L | Polling on start, reconnect, focus and interval |
| 10 | mupdf-rs release gap; vendored MuPDF behind upstream | R4 | H / M | Git pin with a cargo-deny source allow-list; fork plan; OSV-Scanner; ASan soundness tests |
| 11 | Memory per MuPDF worker with K = cores − 1 | R4 | M / M | Total store budget split across workers; heaptrack scenarios; §20 Q27 |
| 12 | Brush fidelity is heuristic; stored-width semantics and eraser lines unverified | R4 | H / M | Calibration plan with device goldens; inverse model; V01 |
| 13 | GUI or render-thread stalls (`updatePaintNode` blocks the GUI) | R4 | M / H | §5.5 rules; Tracy zones; frame-budget scenario tests |
| 14 | Benchmark tooling bus factor (divan release cadence, unreleased Bencher adapter) | R4 | M / L | `bench!` isolates the harness; gungraun is the gate either way |
| 15 | CVEs in MuPDF's vendored third-party C | R4 | M / H | OSV-Scanner; system libraries where possible; prompt updates; v2 sandbox |
| 16 | Typed-text line breaks differ; text-anchored strokes appear shifted in Paperline's view | R5 | Certain / M | Forced metrics from the tablet table; "Approximate text layout" note; only characters are stored; accepted trade-off |
| 17 | Legal exposure around reMarkable fonts | R5 | L / H | No extraction, no loader, no derivative font; unmodified OFL fonts |
| 18 | Template approximations look different from the tablet's | R3 | H / L | Labelled approximate; the tablet renders its own asset from the stored name |
| 19 | EPUB annotations drift after the tablet re-paginates | R3 | M / L | Tablet behaviour; shown as the tablet stores it |
| 20 | A proxy repair breaks tablet connectivity | new | L / H | Mandatory backup, plan diff, typed confirmation, pinned and checksummed proxy release, automatic rollback |
| 21 | The LAN scan is unwelcome or blocked | new | M / L | Opt-in, bounded, port 22 only; manual address always works |
| 22 | AI cost overrun or unintended data exposure | new | M / M | Caps, pre-flight estimates, consent sheets, ink-only images, local providers |
| 23 | The Secret Service owner has a locked collection | R4 | M / M | Asynchronous unlock prompt; owner diagnostic; in-memory fallback without plaintext |
| 24 | Flatpak sandbox limits (secrets, LAN, file access) | new | M / L | `talk-name` for secrets, network share, portals; §20 Q26 |
| 25 | Scope breadth delays editing | new | M / M | Each milestone ships standalone value (M1 read, M2 AI and search, M3 organise); edit classes gated independently |
| 26 | Validation depends on one physical tablet | new | M / M | A synthetic validation folder; backups before each session; server history |

L / I = likelihood / impact (H, M, L).

---

## 20. Open questions

**Formats and the tablet** (settled by the §7.4 cases or device inspection):

1. xochitl's LWW comparison order: `(counter, author)` or `(author, counter)` (V20).
2. How xochitl merges concurrent `.content` and `.metadata` versions: field-level or last writer (V15).
3. Meaning of line `starting_length`, line field 6 values other than `0:1`, SceneInfo fields 6 and 9, RootText field 5, glyph fields 7-9. Passthrough covers reading; are Paperline's written defaults right?
4. Tie-break for duplicate `idx` keys, and the tablet's exact key algorithm.
5. The minimal `.content` for a new notebook that the tablet opens cleanly (V17).
6. Whether third-party GlyphRange highlights are accepted (until then W20 writes highlighter strokes).
7. Image asset UUID byte order (V12).
8. Whether non-device writers must write `is_device = 0` in MigrationInfo, or preserve the existing value.
9. Tablet tolerance of a v4 root on rmfakecloud, which always reports schema 3 (V21). v3 stays the default until settled.
10. Official cloud details: why the official desktop app may write v3 roots; user-token lifetime; whether `desktop-linux` needs its own code page; blob size and rate limits; server-side verification on PUT; semantics of `check-files`, `missing` and `deletedImmutableAction`; garbage collection of old roots and blobs (decides whether undo last commit works there).
11. Tablet behaviour on an index or file it cannot parse: skip the document or fail the whole sync.
12. Which `.rm` code-3 paragraph variant is Subheading and which is Subheading 2 (V07).
13. List geometry (indent per level, marker glyph and position, numbering format); the 1152 px text-width mode; Paper Pro text width and font sizes; tablet fallback fonts for non-Latin text.
14. PDF coordinate scale on Paper Pro: 226/72 or 229/72.

**Product and UI** (resolved 2026-11-28 — every item below takes the recommended answer; this list overrides any conflicting text elsewhere in this spec):

| # | Decision |
|---|---|
| 15 | Inspector Text = paragraph-style picker (Title, Heading, Subheading, Body, bulleted/numbered list, checkbox) + Bold/Italic. No free font, size or alignment controls |
| 16 | Opacity (O) editable only for Highlighter and Shader |
| 17 | Layer lock is view-local, never synced |
| 18 | If V13 fails, Group becomes a session-only selection grouping |
| 19 | No typed text on PDF pages in v1 (follows the tablet) |
| 20 | Templates: Paperline draws its own open look-alikes; it never fetches the tablet's template images |
| 21 | No MyScript provider |
| 22 | Discovery step 1 (server-reported address) dropped; LAN scan only |
| 25 | English in v1; translation infrastructure in place |
| 26 | Flatpak uses the Secret portal |
| 28 | Optional CI job may fetch the MIT rmscene/rmc test corpora; never committed |
| 30 | Focus state shortcut: Ctrl+Alt+\\ |
| 34 | AUR: first release published manually by the maintainer; automation later if wanted |
| 35 | All §14 budgets, SSIM thresholds and other "proposed" values approved as written |

Original questions, kept for traceability:

15. Inspector Text section: the format stores paragraph styles and inline bold/italic only. Accept the style select with a read-only font/size caption, and centre/right alignment disabled? Or drop alignment?
16. Opacity (O) editable only for Highlighter and Shader (ARGB alpha). Acceptable?
17. Layer lock as view-local state, never synced. Acceptable?
18. If V13 fails, should Group be removed, or become a session-only selection grouping?
19. Typed text on PDF pages: the mockup shows it; the tablet forbids it, and v1 follows the tablet. Confirm.
20. Template catalogue: which built-in names to approximate. Is fetching the user's own tablet template images over SSH for local display acceptable after a legal review (the same concern as fonts, R5 §7)?
21. Should the server's MyScript handwriting conversion (`/convert/v1/handwriting`) become a seventh provider (v2)?
22. Discovery step 1: add a device last-seen-address endpoint in the server sub-project, or drop the step?
23. Enabling SSH over Wi-Fi per tablet model and software version, and whether tablet updates regenerate SSH host keys.
24. The exact files the rmfakecloud tablet proxy installation changes (to back up and to restore in repair).
25. Translations: ship the official app's languages (German, Spanish, French) in v1 for parity, or English with the infrastructure ready?
26. Flatpak: Secret Service through `talk-name` vs the Secret portal (Flathub policy); a KDE runtime with Qt ≥ 6.12 at release time.
27. Cap MuPDF workers below cores − 1 if heaptrack shows per-worker document memory dominating?
28. May third-party published test corpora (rmscene, rmc; MIT) be fetched in an optional CI job, given the synthetic-fixtures rule? They are never committed.
29. The per-page stroke limit value the tablet enforces (EDIT-12).
30. The focus-state shortcut (proposed Ctrl+Alt+\\).
31. Whether Qt's high-frequency event compression loses precision for drawing on Wayland with graphics tablets (decides full point streams).
32. The export route for calibration goldens from the tablet (share route through the server, or screen capture over SSH).
33. Z-order of typed text relative to ink layers (§8.1).
34. AUR publishing: automated from CI with a protected environment secret, or manual.
35. Approval of every budget in §14, the SSIM thresholds (§8.5, §15.6), and the other values marked "proposed".
