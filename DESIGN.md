# Snipark Design System (`DESIGN.md`)

**Surface Mode:** Operate — High-frequency, keyboard-first desktop clipboard & capture workbench invoked directly at the text caret or pointer.

## Product World & Intent
- **Human:** Developers, writers, analysts, and power users switching rapidly between editors, browsers, terminals, and chat apps.
- **Task:** Recall, filter, inspect, optionally translate, capture/annotate/pin, and paste content in under 2 seconds without leaving the keyboard.
- **Feel:** Borderless optical **Liquid Glass** — sculpted glass lens hovering directly over the live desktop with zero chalky white outlines, crisp WCAG AA (`>= 4.5:1`) ink legibility over vivid/colorful wallpapers via Apple Popover two-zone blur + YCC luminance compression, and solid anti-swallow app/type icon chips.

## Modular UI Architecture (`crates/snipark-ui/src/`)
- **`shared/`**:
  - `shared/liquid_glass/{mod, math, window, dock, controls, preview}.rs`: Configurable optical Liquid Glass renderer (`WindowGlassSpec`, `DockGlassSpec`, `PopoverGlassSpec`, `LensSpec { center_magnify, .. }`, `synthesize_exterior_selection_shadow`, `motion_duration_ms`, `spring_for_motion`).
  - `shared/ui_kit.rs`: Shared accessible buttons (`solid_button`, `subtle_button`), `status_banner`, `SimpleTooltip`, `TrackWheelAccumulator` (`14px` macOS 120Hz trackpad step accumulator), `format_keycap_label`, `attach_window_drag`, `capture_and_synthesize_live_frame`, and leak-free `drop_render_image` / `replace_render_image`.
  - `shared/glass_controls.rs`: Unified Liquid Glass control primitives (`GlassControlPalette`, `glass_resting_pill`, `glass_drag_capsule_layer`, `glass_snell_droplet_layer`, `glass_slider_visual`, `StripLensSession` + `StripCaptureParams`, `CachedDockGlass` + `resolve_dock_glass_surface`).
  - `shared/{theme, icons, rich_text, text_input, translation, config_store, event_wake}.rs`.
- **Three Zero-Coupling Feature Modules:**
  - `clipboard/{workspace, preview_view}.rs` + `clipboard/panel_view/{mod, overlays, entry_row}.rs`
  - `settings/settings_view/{mod, controls, live_preview, tabs_general, tabs_data}.rs`
  - `capture/{controller, shared_annotation, scroll_runner, pin_view, scroll_hud_view}.rs` + `capture/overlay_view/{mod, session, input, docks, canvas}.rs`

## Signature Elements
1. **Borderless Liquid Glass Floating Workbench (`480 × 440` px content, `22` px radius):**
   - **Configurable Optical Liquid Glass (`shared/liquid_glass/`):**
     - **Default Engine — `liquidGL v3.0` (`GlassEngine::LiquidGl`):** Real refractive rim distortion, smooth bevel bend, chromatic dispersion, and Apple Popover two-zone interior blur + YCC dynamic-range luminance compression so text stays legible over dark, white, or neon wallpapers.
     - **Alternate Engine — `Apple 球面折射` (`GlassEngine::AppleMeniscus`):** Apple 26A434 spherical meniscus lens profile with edge color bleed + Popover core.
     - **Solid Fallback (`GlassEngine::Solid`):** Zero-transparency solid surface (`#F8FAFC` / `#151923`).
     - **Configurable Parameters (persisted in `AppSettings::glass`):** `engine`, `refraction` (`0–100`, default `74`), `bevel_width` (`8–42`, default `22`), `core_legibility` (`0–100`, default `76`), `dispersion` (`0–100`, default `65`), Windows-only `allow_screen_capture` toggle + one-click reset.
   - **Cross-Platform Backing & Anti-Jump Activation:**
     - **Windows 10 & 11:** 20 FPS live backdrop penetration (`WDA_EXCLUDEFROMCAPTURE` + `backdrop_fingerprint` static skip, or snapshot fallback when `allow_screen_capture` is enabled) -> straight-BGRA8 GPUI `RenderImage` optical glass + `GLASS_SHADOW_PAD` (`20` px) soft drop shadow over `WindowBackgroundAppearance::Transparent` with `DWMNCRP_DISABLED` and live border-offset compensation. GPU atlas tiles release immediately via `drop_render_image` / `replace_render_image` (0 idle leak).
     - **macOS:** `gpui::WindowingRequest::Headless` (`Accessory` policy before `[app run]` — zero Dock/Space flash); `NSGlassEffectView` on macOS 26+ (`WindowBackgroundAppearance::Transparent`) and `NSVisualEffectView` + `CALayer` rounded clip on macOS ≤15 (`Blurred`). MainPanel opens hidden as `WindowKind::Floating`, configures + positions + `orderFrontRegardless` + `reveal_floating_window(raw, true)`; CaptureOverlay strips `NonactivatingPanel` and applies `NSWindowStyleMask::Borderless` + `CGShieldingWindowLevel (1000)` + `NSWindowAnimationBehavior::None` + `makeFirstResponder`; Settings uses `MoveToActiveSpace`.
   - **Unified Liquid Glass Controls (D33 / D34 / D35):**
     - **MainPanel & Settings:** Active category tabs, segmented controls, switches, and sliders render real Snell's-law refraction droplets (`center_magnify: true`) over 2-frame own-window captures via `StripLensSession` on Windows (behind-text glass capsule on macOS/Linux); popovers render as `16` px secondary-refraction glass (`synthesize_popover_glass_image`).
     - **Capture, Editor, Pin & Scroll HUD:** All floating docks use Settings-grade `render_frosted_dock_glass_bgra` (`CachedDockGlass`), hollow exterior drop shadows (`synthesize_exterior_selection_shadow`, `alpha == 0` inside selection), and `1.00×` non-magnifying Snell drag droplets (`center_magnify: false`, `D35`) across 8-slot tool rails, property segments, and stroke sliders.
   - **Calm Ledger Rows (Configurable Row Density: Compact `42` px / Standard `48` px / Comfortable `54` px):** `3` px left Cobalt/Ice selection rail, `26 × 26` px (`7` px radius) solid anti-swallow app/type tiles, 2-line typographic hierarchy (`13.5` px medium primary summary, `11.5` px quiet app · metadata), compact right-side state icons (`PinFilled`, `StarFilled`, `Lock`), `1–9` quick-paste cues, and explicit localized micro-tags for `Inferred`/`推测` and `Sensitive`/`敏感`.
2. **Pure Content-Only Liquid Glass Preview Bubble (`18` px radius, adaptive geometry):**
   - **Zero Chrome Bloat:** Displays clipboard content directly over borderless Liquid Glass; M7 image entries with attached OCR text show a clean scrollable OCR footer with Copy/Translate actions.
   - **On-Demand Visibility & Debounced Switching:** Hidden for short single-line plain text (`<= 44` chars), appearing automatically for rich HTML/RTF text, truncated/multi-line text, code, links, images, files, `Space` large preview (up to `440` px), or `Cmd/Ctrl+T` translation. Uses split `bubble_sync_epoch` (`75` ms debounce) & `bubble_close_anim_epoch` (`55` ms retract) with unchanged-target skip and `1.8×` CJK height weighting.
   - **Rich Styled Preview (`shared/rich_text.rs`):** Zero-dependency `CF_HTML`/HTML & RTF parser with WCAG AA `>= 4.5:1` relative-luminance foreground clamping so pasted dark-on-dark or pale-on-light rich text remains legible in both themes.
   - **Concentric Image Fitting:** Fits directly to actual image dimensions with concentric `RADIUS_IMAGE_INNER` (`10` px) corners and a `1` px subtle outline.
3. **macOS 26 Tahoe Preferences Window (`840 × 620` px, 10 Tabs):**
   - `220` px floating glass sidebar with `22 × 22` px colored category badges covering all **10 tabs** (General, Window, Preview, Capture & Pins, Categories, History, Privacy, Hotkeys, Translation, Storage & Diagnostics), pinned auto-dismissing `status_banner`, and deep-linking via `open_settings_window(config, initial_tab, cx)`.
   - **Live Optical Liquid Glass Preview Stage (General Tab):** `480 × 168` px real-time preview over 3 procedural backdrops (`Vivid` / `Dark Code` / `Bright Doc`, zero disk writes, fully released via `drop_preview_cache`).
4. **Embedded Vector Icons (`shared/icons.rs`):**
   - Embedded `16 × 16` (`1.5` px rounded stroke) SVG bytes (including `Icon::EyeOff`) exposed via `svg().data(...)` and `SniparkAssets`.

## Color Tokens (`ThemeTokens` — `shared/theme.rs`)
Every interactive text/button pair is regression-tested for WCAG AA `>= 4.5:1` contrast in both Light and Dark modes.

| Semantic Token | Light | Dark | Role |
| --- | --- | --- | --- |
| `solid_panel_bg` | `#F8FAFC` | `#151923` | `Solid` engine floating surface |
| `solid_sidebar_bg` / `solid_card_bg` | `#F1F5F9` / `#FFFFFF` | `#1A1F2C` / `#1E2433` | Solid-mode Settings sidebar & grouped cards |
| `glass_veil_bg` | `rgba(248,250,252,0.78)` | `rgba(19,23,36,0.73)` | Translucent veil over macOS ≤15 vibrancy |
| `settings_glass_bg` / `settings_glass_card_bg` | `rgba(246,248,252,0.68)` / `rgba(255,255,255,0.62)` | `rgba(18,22,34,0.66)` / `rgba(255,255,255,0.08)` | Tahoe smoked glass workspace & grouped cards |
| `input_bg` | `rgba(15,23,42,0.08)` | `rgba(255,255,255,0.11)` | Borderless search well & segmented track |
| `row_hover_bg` / `row_selected_bg` | `rgba(15,23,42,0.05)` / `rgba(37,99,235,0.13)` | `rgba(255,255,255,0.07)` / `rgba(255,255,255,0.14)` | Row hover & active selection |
| `selection_bg` | `rgba(37,99,235,0.24)` | `rgba(96,165,250,0.34)` | Native text-input selection highlight |
| `text_primary` / `text_secondary` | `#090D16` / `#1E293B` | `#F8FAFC` / `rgba(241,245,249,0.87)` | Primary & supporting ink |
| `text_tertiary` / `text_placeholder` | `rgba(15,23,42,0.76)` / `rgba(15,23,42,0.52)` | `rgba(226,232,240,0.77)` / `rgba(226,232,240,0.50)` | Metadata & input placeholder ink |
| `accent` / `accent_solid` | `#2563EB` / `#1D4ED8` | `#60A5FA` / `#2563EB` | Rails/links vs. WCAG AA solid primary button fills (`text_on_accent` = `#FFFFFF`) |
| `danger` / `danger_solid` | `#DC2626` / `#B91C1C` | `#FDA4AF` / `#DC2626` | Error ink vs. WCAG AA solid destructive CTA fills |
| `warning` / `success` | `#B45309` / `#047857` | `#FCD34D` / `#6EE7B7` | Semantic status callouts & badges |

## Spacing, Geometry & Motion
- **Dimensions:** Main panel `480 × 440` px · Preview bubble adaptive `140–380` px × `40–440` px · Settings window `840 × 620` px · Configurable row height `42` / `48` / `54` px · App/type tile `26` px (`7` px radius).
- **Concentric Radii:** Main panel `22` px · Preview bubble `18` px · Popover `16` px (`RADIUS_POPOVER`) · Setting card `14` px (`RADIUS_CARD`) · Row `12` px (`RADIUS_ROW`) · Inner menu/card row & image `10` px (`RADIUS_MENU_ITEM` / `RADIUS_IMAGE_INNER`) · Chip `8` px (`RADIUS_CHIP`).
- **Purposeful Motion (auto-respects OS `snipark_platform::prefers_reduced_motion()`):**
  - `motion_duration_ms(normal_ms, reduce_motion)` clamps transitions to `<= 60` ms and `spring_for_motion(spring, reduce_motion)` switches to critically damped `SPRING_REDUCED_MOTION` (zero overshoot).
  - Main panel entrance: opacity-only fade on macOS or reduced motion (`145` ms `ease_out_quint()` + `6` px glide on Windows normal motion).
  - Preview bubble switch: `75` ms selection debounce + `55` ms retract → `175` ms open.
  - Zero ambient/idle animations; `QuitMode::Explicit` keeps the tray app alive when all windows are closed.
