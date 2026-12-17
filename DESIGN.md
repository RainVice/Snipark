# Snipark Design System (`DESIGN.md`)

**Surface Mode:** Operate — High-frequency, keyboard-first desktop clipboard workbench invoked directly at the text caret or pointer.

## Product World & Intent
- **Human:** Developers, writers, analysts, and power users switching rapidly between editors, browsers, terminals, and chat apps.
- **Task:** Recall, filter, inspect, optionally translate, and paste a previous clipboard item in under 2 seconds without leaving the keyboard.
- **Feel:** Borderless optical **Liquid Glass** — sculpted glass lens hovering directly over the live desktop with zero chalky white outlines, crisp high-contrast ink legibility over vivid/colorful wallpapers via Apple Popover two-zone blur + YCC luminance compression, and solid anti-swallow app/type icon chips.

## Signature Elements
1. **Borderless Liquid Glass Floating Workbench (`480 × 440` px content, `22` px radius):**
   - **Configurable Optical Liquid Glass (`crates/snipark-ui/src/liquid_glass.rs`):**
     - **Default Engine — `liquidGL v3.0` (`GlassEngine::LiquidGl`):** Real refractive rim distortion, smooth bevel bend, chromatic dispersion, and Apple Popover two-zone interior blur + YCC dynamic-range luminance compression so text stays legible over dark, white, or neon wallpapers.
     - **Alternate Engine — `Apple 球面折射` (`GlassEngine::AppleMeniscus`):** Apple 26A434 spherical meniscus lens profile with edge color bleed + Popover core.
     - **Solid Fallback (`GlassEngine::Solid`):** Zero-transparency solid surface (`#F8FAFC` / `#151923`).
     - **Configurable Parameters (persisted in `AppSettings::glass`):** `engine`, `refraction` (`0–100`, default `74`), `bevel_width` (`8–42`, default `22`), `core_legibility` (`0–100`, default `76`), `dispersion` (`0–100`, default `65`) + one-click reset.
   - **Cross-Platform Backing:**
     - **Windows 10 & 11:** Pre-open GDI `BitBlt` desktop backdrop capture -> straight-BGRA8 GPUI `RenderImage` optical glass + `GLASS_SHADOW_PAD` (`14` px) soft drop shadow over `WindowBackgroundAppearance::Transparent` with `DWMNCRP_DISABLED` (eliminates Win11 grey square frame) and live `GetWindowRect - GetClientRect` border-offset compensation (eliminates 14 px right-edge clipping). Pixel buffers drop immediately on close (0 idle RAM).
     - **macOS:** Runtime `NSGlassEffectView` on macOS 26+ (real-time native Metal Liquid Glass) and native `NSVisualEffectView` + `CALayer` rounded clip (`22` / `18` px) on macOS ≤15 (zero Screen Recording permission prompt).
   - **Zero White Borders & Unified Liquid Glass Controls:** Outer shell, search well, list rows, icon chips, and footer keycaps have zero chalky outlines. Active category tabs (`全部` / `收藏` / …), the top source-filter capsule (`全部来源 ▾`), and circular Pin/Settings actions render as sculpted 3D optical **Liquid Glass droplets** (`synthesize_glass_pill_image`); all in-panel overlays (Source dropdown, Context menu, Category assign, Edit dialog) render as borderless `16` px **secondary-refraction Liquid Glass popovers** (`synthesize_popover_glass_image`) with boosted core legibility and click-away dismissal.
   - **Calm Ledger Rows (`48` px height):** `3` px left Cobalt/Ice selection rail, `26 × 26` px (`7` px radius) solid anti-swallow app/type tiles, 2-line typographic hierarchy (`13.5` px medium primary summary, `11.5` px quiet app · metadata), compact right-side state icons (`PinFilled`, `StarFilled`, `Lock`), and explicit localized micro-tags for `Inferred`/`推测` and `Sensitive`/`敏感`.
2. **Pure Content-Only Liquid Glass Preview Bubble (`18` px radius, adaptive geometry):**
   - **Zero Chrome Bloat:** ZERO header bar, ZERO copy button, ZERO bottom metadata footer — displays ONLY the clipboard item's content over borderless Liquid Glass.
   - **On-Demand Visibility:** Hidden for short single-line plain text (`<= 44` chars), appearing automatically for rich HTML/RTF text, truncated or multi-line text, code, links, images, files, `Space` large preview, or `Ctrl+T` translation.
   - **Rich Styled Preview (`crates/snipark-ui/src/rich_text.rs`):** Zero-dependency `CF_HTML`/HTML & RTF parser rendering bold, italic, underline, strikethrough, adaptive foreground colors, highlights, and IDE syntax-highlighted monospace code via GPUI `StyledText`.
   - **Tight Aspect-Ratio Image Fitting:** Fits directly to actual PNG/image dimensions (e.g. `799 × 35` strip -> sleek `328 × 40` capsule instead of a giant empty box).
   - **Two-Phase Close → Open Switching Animation:** Switching entries plays an `80` ms close shrink/fade -> closes previous window -> captures clean backdrop -> opens new adapted bubble with a `175` ms `ease_out_quint()` entrance.
3. **Linear-Style Preferences Window (`800 × 570` px):**
   - Native Windows 11 `MicaBackdrop` / macOS `Blurred` vibrancy behind a high-opacity anti-bleed workspace (`panel_bg` / `sidebar_bg` / `card_bg` at ~97–98%) and a `204` px left navigation sidebar covering all 9 M1–M4 sections.
   - **Live Optical Liquid Glass Preview Stage (General Tab):** `480 × 168` px real-time preview powered by the exact same `synthesize_liquid_glass_image` shader, rendering a miniature borderless panel + pure-content bubble over 3 switchable procedural diagnostic backdrops (`Vivid` / `Dark Code` / `Bright Doc`, zero disk writes, dropped on close), paired with clickable stepped-track sliders + fine `−`/`+` steppers and `SpringAnimation` switches.
4. **Embedded Vector Icons:**
   - All 38 UI icons live in `crates/snipark-ui/src/icons.rs` as embedded `16 × 16` (`1.5` px rounded stroke) SVG bytes exposed via both `svg().data(...)` and `SniparkAssets` (`gpui::AssetSource`).

## Color Tokens (`ThemeTokens`)
Single source of truth in `crates/snipark-ui/src/theme.rs`.

| Semantic Token | Light | Dark | Role |
| --- | --- | --- | --- |
| `solid_panel_bg` | `#F8FAFC` | `#151923` | `Solid` engine floating surface |
| `glass_veil_bg` | `rgba(248,250,252,0.78)` | `rgba(19,23,36,0.73)` | Fallback translucent veil over macOS ≤15 vibrancy |
| `panel_bg` | `rgba(246,248,252,0.98)` | `rgba(20,24,36,0.98)` | Anti-bleed Settings workspace & modal panels |
| `elevated_bg` | `rgba(255,255,255,0.98)` | `rgba(29,34,48,0.98)` | Popovers, context menus, modal cards |
| `input_bg` | `rgba(15,23,42,0.08)` | `rgba(255,255,255,0.11)` | Borderless search well & segmented track |
| `row_hover_bg` | `rgba(15,23,42,0.05)` | `rgba(255,255,255,0.07)` | Borderless row hover surface |
| `row_selected_bg` | `rgba(15,23,42,0.11)` | `rgba(255,255,255,0.14)` | Borderless active keyboard/pointer selection |
| `chip_bg` | `rgba(15,23,42,0.09)` | `rgba(255,255,255,0.13)` | Borderless source/category/action pills |
| `keycap_bg` | `rgba(15,23,42,0.08)` | `rgba(255,255,255,0.10)` | Borderless miniature footer keycaps |
| `text_primary` | `#090D16` | `#F8FAFC` | High-contrast primary ink over Liquid Glass |
| `text_secondary` | `#1E293B` | `rgba(241,245,249,0.87)` | Supporting labels & active tabs |
| `text_tertiary` | `rgba(15,23,42,0.76)` | `rgba(226,232,240,0.77)` | Metadata, timestamps, keycap labels |
| `accent` | `#2563EB` | `#60A5FA` | Active rail, underline, primary action, pinned badge |
| `danger` / `warning` / `success` | `#DC2626` / `#B45309` / `#047857` | `#FDA4AF` / `#FCD34D` / `#6EE7B7` | Semantic status callouts & badges |

## Spacing, Geometry, Foreground Priority & Motion
- **Spacing Scale:** `4`, `8`, `12`, `16`, `24` px base grid.
- **Dimensions:** Main panel `480 × 440` px · Preview bubble adaptive width `140–380` px × adaptive height `40–360` px · Settings window `800 × 570` px · Row height `48` px · App/type tile `26` px (`7` px radius).
- **Radii:** Main panel `22` px · Preview bubble `18` px · Setting card / popover `10` px · Row / input `8` px · Chip / keycap `4`–`5` px.
- **Foreground Activation, Auto-Dismiss & Crash-Free Close:** Win32 `AttachThreadInput` + `HWND_TOPMOST` + `BringWindowToTop` + `SetForegroundWindow` + `SetActiveWindow` + `SetFocus` (falling back to GPUI's async activation only if foreground wasn't acquired) ensures instant first-key `Esc` responsiveness without Alt-key jitter. Unpinned panel/bubble auto-dismiss combines grace-rescheduling `schedule_dual_window_blur_check` with an OS-authoritative foreground watchdog (`GetForegroundWindow` / `NSApplication::keyWindow`, 2-tick `~60ms` debounce, zero idle overhead). `execute_paste_or_copy` avoids re-entrant entity double-borrows and closes sibling handles via `cx.defer`.
- **Purposeful Motion (auto-respects OS `reduce_motion`):**
  - Main panel entrance: `145` ms `ease_out_quint()` opacity + `6` px glide.
  - Preview bubble switch: `80` ms Close shrink/fade → `175` ms Open expand/slide.
  - Overlays, toasts & Settings tab switches: `120–130` ms `ease_out_quint()`.
  - Settings toggle switches: `SpringAnimation` (`stiffness = 340`, `damping = 28`, `mass = 1.0`).
  - Zero ambient/idle animations; `QuitMode::Explicit` keeps the tray app alive when all windows are closed.

