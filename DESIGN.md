# Snipark Design System (`DESIGN.md`)

**Surface Mode:** Operate — High-frequency, keyboard-first desktop clipboard workbench invoked directly at the text caret.

## Product World & Intent
- **Human:** Developers, writers, analysts, and power users switching rapidly between editors, browsers, terminals, and chat apps.
- **Task:** Recall, filter, inspect, optionally translate, and paste a previous clipboard item in under 2 seconds without leaving the keyboard.
- **Feel:** Precision drafting rail — crisp ink on vellum (Light) or machined graphite with ice focus (Dark). Whisper-quiet structure, zero decorative clutter, immediate spatial legibility.

## Signature Elements
1. **Dual-Window Anchored Inspector Bubble:** `480 × 420` px main panel paired with an independent borderless `320` px side preview window anchored to the active row, flipping right → left → embedded according to screen work area, never dismissing the main panel on internal focus transfer.
2. **Provenance & State Micro-Stamps:** Compact `44` px rows with `6` px concentric inner radius (inside `12` px panel shell), displaying source app badge, explicit `"Inferred"` / `"Unknown"` provenance text (never color-only), tabular-numeric relative timestamps & character counts, and sensitive/pin/favorite/lock markers.
3. **Live Keycap Footer Rail:** Dynamically rendered directly from the active `HotkeyRegistry` (prioritizing `Enter` Paste and `Ctrl/Cmd+T` Translate on narrow widths), with zero permanent translate button or unshipped feature placeholders.

## Color Tokens (`ThemeTokens`)
Single source of truth in `crates/snipark-ui/src/theme.rs`. All components bind exclusively to semantic tokens.

| Semantic Token | Light (`Vellum & Cobalt`) | Dark (`Graphite & Ice`) | Role |
| --- | --- | --- | --- |
| `panel_bg` | `#FFFFFF` | `#191C22` | Main floating panel surface |
| `elevated_bg` | `#FAFBFD` | `#20242C` | Preview bubble, dropdowns, menus |
| `input_bg` | `#F3F5F8` | `#12151A` | Inset search well & form inputs |
| `row_hover_bg` | `#F3F6FA` | `#222732` | Pointer hover state |
| `row_selected_bg` | `#E4EEFF` | `#243D61` | Active keyboard/pointer selection |
| `text_primary` | `#18212F` | `#F1F4F8` | Primary content & active labels |
| `text_secondary` | `#526071` | `#B3BECC` | Supporting metadata & secondary labels |
| `text_tertiary` | `#7A8699` | `#8390A2` | Timestamps, keycaps, counts |
| `text_muted` | `#A0AAB8` | `#5B6678` | Disabled controls & placeholders |
| `accent` | `#1854B4` | `#90BCFF` | Active underline, 2px focus ring, primary action |
| `border` | `rgba(24,33,47,0.10)` | `rgba(241,244,248,0.10)` | Outer shell & popover perimeter |
| `divider` | `rgba(24,33,47,0.06)` | `rgba(241,244,248,0.06)` | Quiet section dividers |
| `danger` | `#B42318` | `#FF9B95` | Destructive actions & error banners |
| `warning` | `#B45309` | `#FBBF24` | Sensitive badges & inferred notices |
| `success` | `#047857` | `#34D399` | Translated state & confirmation toasts |

## Spacing, Geometry & Typography
- **Spacing Scale:** `4`, `8`, `12`, `16`, `24` px only.
- **Dimensions:** Main panel `480 × 420` px · Preview bubble width `320` px · Edge margin `12` px · Caret gap `8` px · Row height `44` px · App badge `20` px.
- **Radii:** Outer panel `12` px · Row / input `6` px · Badge / keycap `4` px (concentric hierarchy).
- **Focus & State:** `2` px solid accent focus ring; active category uses bold weight + bottom accent indicator bar; zero color-only states.
- **Typography:** System UI sans (`14` px body, `12` px auxiliary/caption, `11` px micro stamp), system monospace for code/URLs/keycaps, tabular numerals for all counts/timestamps.
- **i18n Elasticity:** Every tab, button, setting label, and footer hint uses flexible layout or graceful ellipsis so both `zh-CN` and longer `en-US` strings fit without clipping or wrapping collisions.
- **Motion:** Zero ambient animation; instant response for daily shortcuts; hidden windows stop painting.
