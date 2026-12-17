# Snipark Design System (`DESIGN.md`)

**Surface Mode:** Operate — High-frequency, keyboard-first desktop clipboard workbench invoked directly at the text caret or pointer.

## Product World & Intent
- **Human:** Developers, writers, analysts, and power users switching rapidly between editors, browsers, terminals, and chat apps.
- **Task:** Recall, filter, inspect, optionally translate, and paste a previous clipboard item in under 2 seconds without leaving the keyboard.
- **Feel:** Precision drafting rail — crisp archival ink on vellum (Light: *Vellum & Cobalt*) or machined graphite with cool ice reticle (Dark: *Graphite & Ice*). Whisper-quiet structure, zero decorative noise, immediate spatial hierarchy.

## Signature Elements
1. **Command-Palette Floating Frosted-Glass Workbench (`480 × 440` px):**
   - **Native Frosted Glass (`WindowBackgroundAppearance::Blurred`):** Single-layer translucent glass tint (`panel_bg`) + `1` px top specular highlight (`glass_highlight`) + Win11 `DWMWCP_ROUND` / macOS Vibrancy native rounded chrome (zero double-stacked alpha, zero square corner artifacts).
   - **Unified Inset Command Bar:** Single search well with leading vector `Search` icon, frameless `TextInput`, inline circular `Close` clear trigger when non-empty, compact `Filter + ChevronDown` source pill, and icon-only `Pin` & `Settings` actions.
   - **Refined Category Strip:** Horizontal tab rail with bold primary ink, whisper-quiet hover pill, crisp `2` px Cobalt/Ice underline indicator, and subtle `6` px color dots for custom categories.
   - **Calm Ledger Rows (`46` px height):** Crisp `3` px left Cobalt/Ice selection rail, `26 × 26` px soft tonal app/type icon tiles, 2-line hierarchy (`13.5` px medium primary summary, `11.5` px quiet secondary app · metadata row), translucent selection highlight (`row_selected_bg` + `row_selected_border`), compact right-side vector state icons (`PinFilled`, `StarFilled`, `Lock`), and explicit localized micro-tags strictly for `Inferred`/`推测` and `Sensitive`/`敏感`.
   - **Tactile Keycap Footer Rail:** Recessed miniature keycaps (`Enter`, `⌃T`, `⇧Enter`, `Esc`) generated live from `KeybindingProfile` and localized via `snipark-i18n`.
2. **Plan A Adaptive, On-Demand Frosted-Glass Bubble (`320` px width, dynamic `90–356` px height):**
   - Independent borderless frosted-glass (`WindowBackgroundAppearance::Blurred`) callout anchored vertically to the selected row; flips right → left → embedded inside screen work area; never dismisses on internal focus transfer.
   - **On-demand visibility:** Automatically hidden for short single-line plain text (`<= 44` chars, already fully legible in the list row), appearing automatically for truncated text, multi-line text, code, links, images, files, `Space` large preview, or `Ctrl+T` translation.
   - Slim `32` px header (content-type tile, source app, explicit `Inferred`/`Sensitive` stamps, relative time when compact, vector `Copy` action), conditional `24` px footer metadata bar for richer/longer entries, framed inset code & URL cards (`code_bg`), proportional image frame (`image_outline`), file status cards, and structured inline translation callouts.
3. **Linear-Style Preferences Window (`800 × 550` px):**
   - Native Windows 11 `MicaBackdrop` / macOS `Blurred` vibrancy behind a `204` px left navigation sidebar (`sidebar_bg` + `1` px `divider`) with consistent `14.5` px stroke SVG icons for all 9 M1–M4 sections.
   - Grouped `setting_card` containers (`card_bg`, `10` px radius, `1` px internal dividers, zero nested cards), `.min_w_0().w_full()` wrap-safe description layout across all rows, recessed segmented controls with lifted active pills, full-width radio rows, and physics spring `38 × 22` px pill switches (`SpringAnimation`).
4. **Embedded Vector Icons:**
   - All 38 UI icons live in `crates/snipark-ui/src/icons.rs` as embedded `16 × 16` (`1.5` px rounded stroke) SVG bytes exposed via both `svg().data(...)` and `SniparkAssets` (`gpui::AssetSource`) for razor-sharp 1×–3× HiDPI rendering with zero disk I/O.

## Color Tokens (`ThemeTokens`)
Single source of truth in `crates/snipark-ui/src/theme.rs`. All components bind exclusively to semantic translucent glass tokens.

| Semantic Token | Light (`Vellum & Cobalt`) | Dark (`Graphite & Ice`) | Role |
| --- | --- | --- | --- |
| `panel_bg` | `rgba(248,250,253,0.87)` | `rgba(24,27,34,0.86)` | Main frosted-glass panel & settings workspace |
| `elevated_bg` | `rgba(255,255,255,0.91)` | `rgba(32,36,44,0.91)` | Preview bubble, footer rail, popovers, menus |
| `sidebar_bg` | `rgba(243,246,250,0.80)` | `rgba(19,22,28,0.80)` | Settings navigation sidebar over Mica/Vibrancy |
| `card_bg` | `rgba(255,255,255,0.80)` | `rgba(34,38,48,0.80)` | Grouped setting cards |
| `input_bg` | `rgba(237,241,247,0.75)` | `rgba(14,17,22,0.72)` | Inset search well, form inputs, segmented track |
| `code_bg` | `rgba(241,245,250,0.80)` | `rgba(17,20,26,0.80)` | Monospace code & URL preview frames |
| `row_hover_bg` | `rgba(24,33,47,0.05)` | `rgba(255,255,255,0.05)` | Translucent pointer hover surface |
| `row_selected_bg` | `rgba(24,84,180,0.09)` | `rgba(96,165,250,0.14)` | Active keyboard/pointer selection |
| `row_selected_border` | `rgba(24,84,180,0.22)` | `rgba(144,188,255,0.27)` | Zero-jitter `1` px selection ring |
| `glass_highlight` | `rgba(255,255,255,0.80)` | `rgba(255,255,255,0.09)` | `1` px top specular glass edge highlight |
| `keycap_bg` | `rgba(255,255,255,0.86)` | `rgba(255,255,255,0.08)` | Miniature footer & hotkey keycap surface |
| `text_primary` | `#161E2C` | `#F1F4F8` | Primary content & active labels |
| `text_secondary` | `#475569` | `#B3BECC` | Supporting controls & secondary labels |
| `text_tertiary` | `#64748B` | `#8896AA` | Metadata, timestamps, keycap labels |
| `text_muted` | `#8D99AB` | `#637083` | Placeholders & separators |
| `accent` | `#1854B4` | `#90BCFF` | Active indicator, focus halo, primary action |
| `border` | `rgba(24,33,47,0.12)` | `rgba(255,255,255,0.13)` | Outer glass shell, cards, popovers |
| `divider` | `rgba(24,33,47,0.07)` | `rgba(255,255,255,0.06)` | Quiet section & card-row dividers |
| `image_outline` | `rgba(0,0,0,0.09)` | `rgba(255,255,255,0.10)` | Pure neutral `1` px image frame outline |
| `danger` | `#B42318` | `#FF9B95` | Destructive actions & error callouts |
| `warning` | `#B45309` | `#FBBF24` | Sensitive / inferred micro-tags & pause banner |
| `success` | `#047857` | `#34D399` | Translated state & saved confirmation |

## Spacing, Geometry, Depth & Keyboard Focus
- **Spacing Scale:** `4`, `8`, `12`, `16`, `24` px base grid.
- **Dimensions:** Main panel `480 × 440` px (respects saved size) · Preview bubble width `320` px × adaptive height `90–356` px · Settings window `800 × 550` px · Row height `46` px · App/type tile `26` px.
- **Radii:** Outer shell `8` px (matches Win11 `DWMWCP_ROUND`) · Setting card / popover `10` px · Row / input `7`–`8` px · Chip / keycap `4`–`5` px.
- **Depth Strategy:** OS-native Acrylic/Vibrancy/Mica blur + `1` px translucent border + `1` px top specular highlight + layered `BoxShadow` stacks centralized in `ThemeTokens` (`popover_shadow`, `focus_shadow`, `control_lift_shadow`).
- **Keyboard & Escape Contract:** `DismissPanel` action bound globally to `escape` (`cx.bind_keys`), wired on `MainPanelView`, `PreviewBubbleView`, `SettingsWindowView`, and every `TextInput`. Safe re-entrancy-proof window closing (`close_panel_and_preview_from` with `cx.defer` fallback) guarantees `Esc`/`Enter` always close both windows cleanly with zero zombie duplicates.
- **i18n Elasticity:** 100% of natural-language UI strings flow through `snipark-i18n`; `.min_w_0().w_full()` wrap and `.truncate()` rules ensure zero text collision across `zh-CN` and `en-US`.
- **Purposeful Motion (auto-respects OS `reduce_motion`):**
  - Main panel entrance: `145` ms `ease_out_quint()` opacity + `6` px vertical glide.
  - Adaptive preview bubble entrance: `135` ms `ease_out_quint()` opacity + `4` px glide.
  - Overlays, toasts & Settings tab switches: `120–130` ms `ease_out_quint()` fade/slide.
  - Settings toggle switches: critically-damped GPUI `SpringAnimation` (`stiffness = 340`, `damping = 28`, `mass = 1.0`).
  - Zero ambient/idle animations; `QuitMode::Explicit` keeps the tray app alive when all windows are closed.
