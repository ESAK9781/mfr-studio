# MFR Studio — End-to-End UI & Visual UX Audit

**Scope**: Visual, interactive, and code-level audit of `crates/mfr-app` (GPUI `0.3`) against `SPEC.md` and **AFH 33-337 (*The Tongue and Quill*)**.

**Methodology**: Built `mfr-app --features screenshot` and captured/inspected 39 screenshots spanning:
- **Landing Page**: dark, light, narrow (`860×640`), wide (`1440×900`), click-to-open, `Cmd+K` from landing.
- **Document Canvas**: dark, light, Official Memo, Margin Guides, narrow (`860×640`), Library Rail (`Cmd+B`), Structured Field Panel (`Cmd+\`), scroll to bottom (`Add to memo`), and active inline editing (`Letterhead`, `Date`, `MEMORANDUM FOR`, `SUBJECT:`, `Paragraph` single- and multi-line, `Signature Block`).
- **Overlays & Modals**: Command Palette (dark/light/typing), Template Gallery (default + `860×520`), Personnel Directory, Settings (`Defaults & Header`, `Signature Blocks`, `MCP & Files`, light mode, `860×640`), Export & Sign (dark/light/`860×520`), Diagnostics Drawer (empty + populated), Document Kind Popover, Recent Library Modal.
- **Interactive Probes**: Click-to-edit coordinates, `Enter`/`Tab` outline authoring, scroll wheel, and focus-transfer keystroke sequences (`doc,paragraph` → `Cmd+K` → type → `Esc`).

---

## P0 — Broken / Blocking UX Issues

### 1. Typing in Command Palette, Template Gallery, or Recent Library silently corrupts the active document
- **Where**: `crates/mfr-app/src/workspace.rs:1293-1309`, `crates/mfr-app/src/workspace.rs:2697-2708`, `crates/mfr-app/src/workspace.rs:1630-1649`
- **Observed**: Confirmed via probe (`MFR_SCREENSHOT_STATE=doc,paragraph` + `MFR_SCREENSHOT_KEYS="cmd-k t h e m e escape"`). When editing any block on the canvas and pressing `Cmd+K`, `Cmd+N`, or `Cmd+Shift+O`, focus remains inside the canvas `TextInput` behind the modal backdrop. Every character typed into the modal search query is simultaneously inserted into the document via `TextInput`'s `EntityInputHandler` (resulting in `2. Attendees: [Rank Name (ORG/SYM)], [Rank Name (ORG/SYM)].theme`), and `Backspace` deletes document text. Even the active gutter controls remain visible behind the scrim.
- **Fix**: Have `open_command_palette`, `open_template_gallery`, `open_save_as_template`, and `open_recent_library` accept `window: &mut Window` and `cx: &mut Context<Self>`, call `self.canvas.update(cx, |c, cx| c.deactivate(cx))`, and transfer focus to `window.focus(&self.focus_handle, cx)` (and ideally replace manual `KeyDownEvent` string accumulation in these modals with a real `Entity<TextInput>`).

### 2. Modals overflow and clip off-screen at supported window heights (`640px` and min height `520px`)
- **Where**: `crates/mfr-app/src/main.rs:179` (`window_min_size: 760×520`), `crates/mfr-app/src/modals/settings.rs` (`max_h(px(640.0))` + `pt(px(56.0))`), `crates/mfr-app/src/modals/templates.rs:285-293` (`pt(px(56.0))` + `max_h(px(548.0))`), `crates/mfr-app/src/modals/export_sign.rs`
- **Observed**: At `860×640`, `SettingsModal` overflows past the bottom of the viewport, completely clipping its footer (`Esc Close` / `Cmd/Ctrl+,`) and the lower half of the `Default Date Format` pills (with the rest of the tab unreachable without knowing it scrolls). At the configured minimum window size (`860×520`), `TemplateGallery` clips its bottom rows and footer completely off-screen, and `ExportSignModal` touches both viewport edges (any lint banner or CAC PIN section will push the `Export` button off-screen).
- **Fix**: Constrain all modal backdrops with vertical padding (`py(px(24.0))`) and give dialog containers `max_h_full()` (or `max_h(relative(0.88))`) with `flex_1().min_h_0().overflow_y_scroll()` on their body container so headers and action footers are always pinned inside the viewport down to `520px` height.

### 3. Document-wide `Cmd+O` shortcut is contradictory across the UI
- **Where**: `crates/mfr-app/src/main.rs:56-57`, `crates/mfr-app/src/modals/palette.rs:101`, `crates/mfr-app/src/workspace.rs:2480`, `crates/mfr-app/src/modals/settings.rs` (`MCP & Files` tab)
- **Observed**: `main.rs` binds `Cmd/Ctrl+O` to `OpenMfrFile` (native file dialog) and `Cmd/Ctrl+Shift+O` to `OpenRecentLibrary`. However, the Command Palette advertises `Open Recent MFRs / Search Library...` as `⌘O`, and the Recent Library modal footer displays `Cmd/Ctrl+O`, while Settings → MCP & Files also displays `Open .mfr... (⌘O)`. Users pressing `Cmd+O` expecting the library switcher get a native OS file picker instead.
- **Fix**: Update `palette.rs:101` and `workspace.rs:2480` to `Cmd/Ctrl+Shift+O` (formatted via `format_shortcut`) so every surface matches `main.rs:56-57`.

---

## P1 — High-Impact Usability & Visual Shortcomings

### 4. AFH 33-337 visual fidelity discrepancies between live canvas and exported PDF
- **Where**: `crates/mfr-app/src/canvas.rs:1524-1536`, `crates/mfr-app/src/canvas.rs:1650`, `crates/mfr-app/src/canvas.rs:1951`, vs `crates/mfr-export/src/pdf.rs:311-314`, `crates/mfr-export/src/pdf.rs:367-408`
- **Observed**:
  1. **Letterhead font fallback**: `canvas.rs` requests `font_family("Copperplate Gothic Bold")`, which does not exist on macOS (macOS ships `"Copperplate"`). GPUI silently falls back to system sans-serif, making `DEPARTMENT OF THE AIR FORCE` look plain and misaligned compared to AFH 33-337 and the PDF exporter (`Helvetica-Bold` re-centered in `pdf.rs:350-361`).
  2. **Empty circle seal placeholder**: On the canvas, the DoD/USAF seal renders as a faint empty gray ring (`border_color(t.paper_ink.opacity(0.25))`), whereas `pdf.rs` draws a black double-ring + 5-pointed star vector emblem. Additionally, at `1.50"` dynamic margins (`doc_guides`), the seal's right edge touches the left margin guide.
- **Fix**: Use `"Copperplate"` on macOS (with fallback to `"Copperplate Gothic Bold"` on Windows) and paint the same monochrome double-ring + 5-pointed star vector seal (via GPUI `canvas` / path builder) so canvas preview matches exported PDF.

### 5. Multi-line paragraphs jump horizontally and break AFH 33-337 flush-left wrapping during inline editing
- **Where**: `crates/mfr-app/src/canvas.rs:562-577`, `crates/mfr-app/src/canvas.rs:1648-1695`
- **Observed**: Confirmed in `mfr_probe_para1_wrap_jump.png`. Inactive paragraphs wrap line 2+ flush-left under the label (`1.`) per AFH 33-337 p. 180. Clicking to edit swaps in a `TextInput` positioned at `input_x = text_x` (to the right of `1.  `), forcing line 2+ into a hanging indent. For deeper subparagraphs (`a.`, `(1)`, `(a)`), the text jumps up to 1.5+ inches rightward and re-wraps differently while typing.
- **Fix**: Support a first-line indent (`first_line_indent_px`) inside `TextInput` layout/shaping so the input spans `[left_margin, right_margin]` while only line 1 starts after the paragraph label—eliminating the layout jump on click and keeping WYSIWYG line breaks exact.

### 6. Floating gutter controls are detached far from the active block (up to 600px away) and lack tooltips
- **Where**: `crates/mfr-app/src/canvas.rs:1597-1606`, `crates/mfr-app/src/canvas.rs:1720-1727`, `crates/mfr-app/src/canvas.rs:1742-1846`
- **Observed**:
  - When editing `Date` (flush right) or `Signature Block` (at `4.5"` on the right half), their controls (`Fmt`, `Person`, `//S//`, `Dual`, `×`) appear in the **far left gutter outside the paper** — 500–600px away from the user's gaze and cursor.
  - Controls use terse/cryptic labels (`Fmt`, `//S//`, `↑`, `↓`, `+`, `←`, `→`, `×`) with no hover tooltips.
  - Because `DocumentCanvas` renders no initial editing affordance on open, new users see a static-looking PDF sheet with no hint that clicking any element edits it inline.
- **Fix**: Anchor block action bars contextually near the active block's focus ring (e.g., compact floating pill bar directly above-right of the active block, or in the nearest gutter), add hover tooltips with keyboard shortcuts (`Tab` / `Shift+Tab` / `Alt+↑↓`), and show a subtle hover outline + pointer/text cursor cue.

### 7. `"Add to memo"` optional-block strip is buried below the bottom of the 11" sheet
- **Where**: `crates/mfr-app/src/canvas.rs:1905-1943`, `crates/mfr-app/src/canvas.rs:2053`
- **Observed**: At default `Fit` zoom on a `1280×820` window, a standard 1-page MFR displays only the top ~75% of the sheet. The `"Add to memo"` chips (`+ ATTENTION:`, `+ References`, `+ Dual Signature`, `+ Attachments`, `+ cc:`, `+ DISTRIBUTION:`) sit *below* the entire 11" page, completely off-screen until the user scrolls past ~5 inches of empty white paper.
- **Fix**: Surface an `"Insert ▾"` menu in the top toolbar (or a subtle floating `+` inserter / slash command on the canvas) in addition to the bottom strip so optional AFH 33-337 sections are immediately discoverable without scrolling.

### 8. Signature block inline editor shows misleading `"optional"` 3rd line on 2-line Separate-Page MFRs
- **Where**: `crates/mfr-app/src/canvas.rs:102`, `crates/mfr-app/src/canvas.rs:579-586`, `crates/mfr-app/src/editor.rs` (`Field::SigOrg` placeholder)
- **Observed**: Confirmed in `doc_signature.png`. On a Separate-Page MFR (which per SPEC §2.1 & AFH 33-337 uses a **2-line** modified signature block: `NAME` + `ORG/SYMBOL`), clicking the signature block renders a 3rd input with gray placeholder `"optional"`. It neither explains what the 3rd line is nor respects MFR 2-line rules.
- **Fix**: Hide `Field::SigOrg` on `MfrSeparatePage` (or label placeholders explicitly: `"FIRST M. LAST"`, `"ORG/SYMBOL"` for MFR; `"FIRST M. LAST, Rank, USAF"`, `"Duty Title"`, `"Organization (if not in letterhead)"` for Official Memo).

### 9. Stale Command Palette label & misleading Diagnostics status/labels
- **Where**: `crates/mfr-app/src/modals/palette.rs:314-320`, `crates/mfr-app/src/workspace.rs:1659-1671`, `crates/mfr-app/src/diagnostics.rs:67-72`
- **Observed**:
  - `Cmd/Ctrl+\` in Command Palette is still titled `"Toggle Live US Letter Preview"` (`PaletteAction::TogglePreview`), even though it actually toggles the right-hand **Structured Field Panel** (`show_fields`), matching `main.rs:102` (`"Toggle Field Panel"`).
  - In `official_diag.png`, the topbar compliance pill displays a **green dot** alongside `AFH 33-337 · 1` when 1 `Info` diagnostic exists (`workspace.rs:1663` falls through to `t.success` for `Info`-only diagnostics).
  - In the Diagnostics Drawer (`diagnostics.rs:67-72`), subparagraph `3.b.` is labeled `"Paragraph 5"` (raw 1-based flat `Vec` index), which is confusing when the memo only has numbered paragraphs `1`, `2`, `3`.
- **Fix**: Rename the palette command to `"Toggle Structured Field Panel"`, use `t.accent` for `Info`-only compliance dots, and compute the AFH 33-337 hierarchical label (e.g., `Paragraph 3.b.`) in `diagnostics::target_label`.

### 10. Searchable modals (`Palette`, `Templates`, `Library`, `People`) lack real text inputs
- **Where**: `crates/mfr-app/src/workspace.rs:1590-1651`, `crates/mfr-app/src/modals/palette.rs`, `crates/mfr-app/src/modals/templates.rs`, `crates/mfr-app/src/modals/people.rs`
- **Observed**: All four search bars are static `div`s with manual `KeyDownEvent` character appending—no `Cmd+V` paste, no `Cmd+A` select-all, no `Alt+Backspace` delete-word, no left/right caret movement, and no IME support.
- **Fix**: Reuse `Entity<TextInput>` inside these modals (as `LandingState` and `SettingsModal` already do) for consistent native text editing.

### 11. Settings Modal tab content silently clips without scroll cues and jumps in height
- **Where**: `crates/mfr-app/src/modals/settings.rs:1398-1416`, `crates/mfr-app/src/modals/settings.rs` (`render_people_tab`)
- **Observed**:
  - On `Defaults & Header`, everything below `Default Date Format` (`Auto Margins`, `Auto-Fit Font`, `2-Page Numbers`, `Appearance`, `Apply to Current Document`) is clipped below the fold with no visible scrollbar or fade cue.
  - Switching between `Defaults & Header` (tall) and `Signature Blocks` (short) causes the modal box to abruptly shrink and jump vertically.
  - In `Signature Blocks`, `BESTIN D. BLUE Capt, USAF` is missing the comma between the name and rank (`BESTIN D. BLUE, Capt, USAF`).
- **Fix**: Give `SettingsModal` a consistent height (e.g. `h(px(540.0)).max_h(relative(0.88))`), add a visible scrollbar thumb or subtle bottom fade when scrollable, and fix the missing comma in the person row formatter.

### 12. Open `ExportSignModal` / `PeopleModal` do not react to live theme changes
- **Where**: `crates/mfr-app/src/workspace.rs:1322-1350`, `crates/mfr-app/src/modals/export_sign.rs:253`, `crates/mfr-app/src/modals/people.rs:870`
- **Observed**: Confirmed in `mfr_probe_export_light.png` (dark Export modal floating over a light workspace). Both modals copy `theme: Theme` at construction time and never sync if the theme toggles while open.
- **Fix**: Add `set_theme(&mut self, theme: Theme, cx: &mut Context<Self>)` to `ExportSignModal` and `PeopleModal` and call them from `WorkspaceView::set_dark_mode` / `toggle_theme` (matching `sync_settings_modal`).

---

## P2 — Polish & Delight Improvements

### 13. Landing Page template strip clips descriptions without ellipsis and hides horizontal scrollability
- **Where**: `crates/mfr-app/src/landing.rs:522-568`, `crates/mfr-app/src/landing.rs:649-658`, `crates/mfr-app/src/landing.rs:493`
- **Observed**:
  - Template card descriptions use `h(px(28.0)).overflow_hidden()` without line-clamping/ellipsis, slicing text mid-sentence (e.g. `"violated, member response,"`, `"memorandum with FROM:,"`).
  - Only ~5.2 of 10 templates are visible in the horizontal strip; the 6th card is hard-clipped at the right edge with no right-edge fade or `<` / `>` scroll buttons for mouse users.
  - `"Template Gallery ⌘N"` (`landing.rs:493`) hardcodes `\u{2318}N` instead of calling `theme::format_shortcut("Cmd/Ctrl+N")`.
  - The search icon `\u{2315}` (`landing.rs:339`) renders undersized and slightly misaligned.
- **Fix**: Shorten template card subtitles to cleanly fit 2 lines (or truncate with `…`), add subtle left/right scroll buttons or edge fade on the template strip, and use `format_shortcut("Cmd/Ctrl+N")`.

### 14. Inconsistent modal footer chrome & platform shortcut formatting
- **Where**: `crates/mfr-app/src/workspace.rs:2301-2311`, `crates/mfr-app/src/workspace.rs:2468-2481`, `crates/mfr-app/src/modals/settings.rs:1418-1432`
- **Observed**: `CommandPalette`, `TemplateGallery`, `PeopleModal`, and `ExportSignModal` use crisp `render_keycap` + `render_footer_hint` + `format_shortcut` (`⇧⌘D`, `⌘K`). By contrast, `SettingsModal` and `RecentLibrary` render raw plain-text footers (`Esc Close`, `Cmd/Ctrl+,`, `Up/Down Navigate · Enter Open · Esc Close`, `Cmd/Ctrl+O`), and `Settings → MCP & Files` mixes hardcoded `⌘S`/`⇧⌘S`/`⌘O` with literal `Cmd/Ctrl+,` in the same dialog.
- **Fix**: Standardize `SettingsModal` and `RecentLibrary` on `theme::render_keycap`, `theme::render_footer_hint`, and `theme::format_shortcut`.

### 15. Inline block micro-label overlap & asymmetric letterhead/date focus rings
- **Where**: `crates/mfr-app/src/canvas.rs:532-544`, `crates/mfr-app/src/canvas.rs:1728-1737`
- **Observed**:
  - The blue floating block label (`top: -18px`) overlaps the blank line right below the preceding paragraph (`doc_paragraph.png`) and is redundant on labeled blocks (`SUBJECT:` floating directly above `SUBJECT:`).
  - Clicking `Letterhead` draws an asymmetric focus box (`+72pt` padding on the right, tight on the left). Clicking `Date` stretches the focus box far past the right margin (`LETTER_WIDTH_PT - 18.0`) instead of keeping it right-aligned.
- **Fix**: Omit the floating label on blocks that already display an inline AFH 33-337 prefix (`SUBJECT:`, `MEMORANDUM FOR`, `FROM:`), center the letterhead focus box symmetrically, and right-align the Date input to `right_edge`.

### 16. Top toolbar visual polish: tiny Unicode icons, low-contrast toggles, and cryptic compact labels
- **Where**: `crates/mfr-app/src/workspace.rs:1655-1852`, `crates/mfr-app/src/workspace.rs:2594-2613`
- **Observed**:
  - Settings (`⚙`) and Theme (`☀`/`☾`) buttons render as tiny low-contrast Unicode glyphs (especially `☀` in dark mode at `860×640`).
  - Toggle buttons (`Letterhead`, `Guides`) only differentiate active vs inactive by muted vs bright text color, with no pill background or state indicator (and `Letterhead` cycles 3 modes invisibly).
  - Compact toolbar abbreviations (`Sig`, `Head`, `• ✓`) have no tooltips.
- **Fix**: Give active toggles a subtle `bg(t.accent_soft())` / `text_color(t.accent)` pill, show the current letterhead mode on hover or via a dropdown, increase icon button size/contrast, and add tooltips to all toolbar actions.

### 17. Minor ergonomic & state polish items
- **Command Palette on Landing Page** (`mfr_probe_landing_cmd_k.png`): Offers document-only actions (`Toggle Authority Line`, `Convert SUBJECT: to Title Case`, etc.) even when no document is visible. Filter or dim document-scoped commands when `screen == WorkspaceScreen::Landing`.
- **Structured Field Panel (`Cmd+\`) Date Format Pills** (`doc_fields.png`): Show hardcoded example dates (`15 October 2026`, `15 Oct 26`, `October 15, 2026`) right under the live date (`11 December 2026`). Render the *actual* document date in each format instead.
- **Library Rail (`Cmd+B`)** (`doc_rail.png`): Fixed `232px` width truncates almost every document subject (`Quarterly Readiness Re...`), and `People` is pushed to the bottom edge. Consider widening slightly (`260px`) or allowing 2-line subject wrapping.

---

## Summary Priority Matrix

| Priority | # | Issue | Primary File(s) |
|---|---|---|---|
| **P0** | 1 | Typing in Palette/Templates/Library corrupts active canvas block | `workspace.rs:1293-1309, 2697-2708` |
| **P0** | 2 | Modals clip off-screen at `640px` and min `520px` heights | `modals/settings.rs`, `modals/templates.rs`, `modals/export_sign.rs` |
| **P0** | 3 | `Cmd+O` shortcut conflict (File Open vs Recent Library) | `main.rs:56-57`, `modals/palette.rs:101`, `workspace.rs:2480` |
| **P1** | 4 | Canvas vs PDF fidelity (Copperplate font fallback, empty circle seal) | `canvas.rs:1524-1536, 1951`, `pdf.rs:311-408` |
| **P1** | 5 | Multi-line paragraphs jump to hanging indent while editing | `canvas.rs:562-577, 1648-1695` |
| **P1** | 6 | Gutter controls 500–600px away from Date/Signature, no tooltips | `canvas.rs:1597-1846` |
| **P1** | 7 | `"Add to memo"` strip buried below 11" sheet | `canvas.rs:1905-1943, 2053` |
| **P1** | 8 | Signature editor shows `"optional"` 3rd line on 2-line MFRs | `canvas.rs:102, 579-586` |
| **P1** | 9 | Stale `Cmd+\` label, green dot on Info lint, flat `Paragraph 5` label | `modals/palette.rs:315`, `workspace.rs:1663`, `diagnostics.rs:67-72` |
| **P1** | 10 | Modal search bars aren't real `TextInput`s (no paste/caret/select) | `workspace.rs:1590-1651`, `modals/people.rs` |
| **P1** | 11 | Settings modal clips silently, jumps height across tabs, missing comma | `modals/settings.rs:1398-1416` |
| **P1** | 12 | Open Export/People modals ignore live theme switches | `workspace.rs:1322-1350`, `modals/export_sign.rs`, `modals/people.rs` |
| **P2** | 13 | Landing template descriptions clip mid-sentence; hidden h-scroll | `landing.rs:493, 522-568, 649-658` |
| **P2** | 14 | Inconsistent modal footers & hardcoded `⌘` / `Cmd/Ctrl+` strings | `workspace.rs:2468-2481`, `modals/settings.rs:1418-1432` |
| **P2** | 15 | Overlapping micro-labels & asymmetric Letterhead/Date focus rings | `canvas.rs:532-544, 1728-1737` |
| **P2** | 16 | Tiny toolbar Unicode icons, subtle toggle states, cryptic compact labels | `workspace.rs:1655-1852, 2594-2613` |
| **P2** | 17 | Landing Cmd+K doc commands, hardcoded Date pills, narrow sidebar | `modals/palette.rs`, `editor.rs`, `workspace.rs:1926` |
