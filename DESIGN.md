# Snipark Design System (`DESIGN.md`)

**Surface Mode:** Operate — High-frequency, keyboard-first desktop clipboard workbench invoked directly at the text caret or pointer.

## Product World & Intent
- **Human:** Developers, writers, analysts, and power users switching rapidly between editors, browsers, terminals, and chat apps.
- **Task:** Recall, filter, inspect, optionally translate, and paste a previous clipboard item in under 2 seconds without leaving the keyboard.
- **Feel:** Precision drafting rail — crisp archival ink on vellum (Light: *Vellum & Cobalt*) or machined graphite with cool ice reticle (Dark: *Graphite & Ice*). Whisper-quiet structure, zero decorative noise, immediate spatial hierarchy.

## Signature Elements
1. **Command-Palette Floating Workbench (`480 × 440` px):**
   - **Unified Inset Command Bar:** Single search well with leading vector `Search` icon, frameless `TextInput`, inline circular `Close` clear trigger when non-empty, compact `Filter + ChevronDown` source pill, and icon-only `Pin` & `Settings` actions (zero raw ASCII/text buttons).
   - **Refined Category Strip:** Horizontal tab rail with bold primary ink, whisper-quiet hover pill, crisp `2` px Cobalt/Ice underline indicator, and subtle `6` px color dots for custom categories.
   - **Calm Ledger Rows (`46` px height):** `26 × 26` px soft tonal app/type icon tiles (low-chroma tinted surface + crisp `1` px translucent border + `13.5` px vector icon or app monogram), 2-line hierarchy (`13.5` px medium primary summary, `11.5` px quiet secondary app · metadata row), zero-jitter `1` px hairline selection ring (`row_selected_bg` + `row_selected_border`), compact right-side vector state icons (`PinFilled`, `StarFilled`, `Lock`), and explicit localized micro-tags strictly for `Inferred`/`推测` and `Sensitive`/`敏感` (never color-only).
   - **Tactile Keycap Footer Rail:** Recessed miniature keycaps (`Enter`, `⌃T`, `⇧Enter`, `Esc`) generated live from `KeybindingProfile` and localized via `snipark-i18n`.
2. **Dual-Window Anchored Inspector Bubble (`320` px):**
   - Independent borderless floating preview paired with the main panel (flips right → left → embedded inside screen work area; never dismisses on internal focus transfer).
   - Clean `40` px header (content-type tile, source app, explicit `Inferred`/`Sensitive` stamps, vector `Copy` action), framed inset code & URL cards (`code_bg`), proportional image frame with `1` px pure neutral hairline outline (`image_outline`), file status cards with availability dot + text, and structured inline translation callouts (Consent, Sensitive Warning, Loading, Translated banner, Error).
3. **Linear-Style Preferences Window (`780 × 540` px):**
   - `204` px left navigation sidebar (`sidebar_bg` + `1` px `divider`) with consistent `14.5` px stroke SVG icons for all 9 M1–M4 sections.
   - Grouped `setting_card` containers (`card_bg`, `10` px radius, `1` px internal dividers, zero nested cards), recessed segmented controls with lifted active pills, full-width radio rows for long localized placement/preview options, smooth `38 × 22` px pill switches, and live theme/locale sync across all inputs.
4. **Native Window Corners & Embedded Vector Icons:**
   - Full-bleed opaque backdrop inside an `8` px hairline-bordered shell aligns cleanly with Windows 11 `DWMWA_WINDOW_CORNER_PREFERENCE = DWMWCP_ROUND` + native DWM drop shadow and macOS rounded popup chrome — zero black square corner artifacts.
   - All 38 UI icons live in `crates/snipark-ui/src/icons.rs` as embedded `16 × 16` (`1.5` px rounded stroke) SVG bytes exposed via both `svg().data(...)` and `SniparkAssets` (`gpui::AssetSource`) for razor-sharp 1×–3× HiDPI rendering with zero disk I/O.

## Color Tokens (`ThemeTokens`)
Single source of truth in `crates/snipark-ui/src/theme.rs`. All components bind exclusively to semantic tokens.

| Semantic Token | Light (`Vellum & Cobalt`) | Dark (`Graphite & Ice`) | Role |
| --- | --- | --- | --- |
| `panel_bg` | `#FFFFFF` | `#191C22` | Main floating panel & settings workspace |
| `elevated_bg` | `#FAFBFD` | `#20242C` | Preview bubble, footer rail, popovers, menus |
| `sidebar_bg` | `#F6F8FB` | `#15181E` | Settings navigation sidebar |
| `card_bg` | `#F8FAFC` | `#1E222A` | Grouped setting cards |
| `input_bg` | `#F2F4F8` | `#12151A` | Inset search well, form inputs, segmented track |
| `code_bg` | `#F4F6FA` | `#13161C` | Monospace code & URL preview frames |
| `row_hover_bg` | `#F3F6FA` | `#222732` | Pointer hover surface |
| `row_selected_bg` | `#E4EEFF` | `#243D61` | Active keyboard/pointer selection |
| `row_selected_border` | `rgba(24,84,180,0.22)` | `rgba(144,188,255,0.26)` | Zero-jitter `1` px selection ring |
| `keycap_bg` | `#FFFFFF` | `#242934` | Miniature footer & hotkey keycap surface |
| `text_primary` | `#18212F` | `#F1F4F8` | Primary content & active labels |
| `text_secondary` | `#526071` | `#B3BECC` | Supporting controls & secondary labels |
| `text_tertiary` | `#6E7B8F` | `#8694A8` | Metadata, timestamps, keycap labels |
| `text_muted` | `#8D99AB` | `#637083` | Placeholders & separators |
| `accent` | `#1854B4` | `#90BCFF` | Active indicator, focus halo, primary action |
| `border` | `rgba(24,33,47,0.10)` | `rgba(241,244,248,0.10)` | Outer shell, cards, popovers |
| `divider` | `rgba(24,33,47,0.06)` | `rgba(241,244,248,0.06)` | Quiet section & card-row dividers |
| `image_outline` | `rgba(0,0,0,0.10)` | `rgba(255,255,255,0.10)` | Pure neutral `1` px image frame outline |
| `danger` | `#B42318` | `#FF9B95` | Destructive actions & error callouts |
| `warning` | `#B45309` | `#FBBF24` | Sensitive / inferred micro-tags & pause banner |
| `success` | `#047857` | `#34D399` | Translated state & saved confirmation |

## Spacing, Geometry, Depth & Keyboard Focus
- **Spacing Scale:** `4`, `8`, `12`, `16`, `24` px base grid.
- **Dimensions:** Main panel `480 × 440` px (respects saved size) · Preview bubble width `320` px · Settings window `780 × 540` px · Row height `46` px · App/type tile `26` px.
- **Radii:** Outer shell `8` px (matches Win11 `DWMWCP_ROUND`) · Setting card / popover `10` px · Row / input `7`–`8` px · Chip / keycap `4`–`5` px.
- **Depth Strategy:** Translucent `1` px hairlines for structural containers; layered `BoxShadow` stacks centralized in `ThemeTokens` (`popover_shadow`, `focus_shadow`, `control_lift_shadow`) for floating menus, `2` px zero-jitter focus halos, and tactile control lift.
- **Keyboard & Escape Contract:** `DismissPanel` action bound globally to `escape` (`cx.bind_keys`), wired on `MainPanelView`, `PreviewBubbleView`, `SettingsWindowView`, and every `TextInput` with `on_key_down` fallback + explicit `window.activate_window()` & activation focus recovery — strictly yielding to active CJK IME composition (`is_composing_ime()`) before dismissing overlays → translation → search query → floating panel.
- **i18n Elasticity:** 100% of natural-language UI strings flow through `snipark-i18n`; flexible wrapping and truncation ensure zero clipping across `zh-CN` and `en-US`.
- **Motion:** Zero ambient animation; instant response for daily keyboard shortcuts; `QuitMode::Explicit` keeps the tray app alive when all windows are closed.
