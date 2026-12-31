# 03 · 主题与视觉规范

默认跟随系统，可切浅色和深色。统一使用逻辑像素，主题令牌唯一收口于 `crates/snipark-ui/src/shared/theme.rs`（`ThemeTokens`），业务组件不写硬编码颜色、阴影或按平台复制样式；所有语义前景/填充组合均通过自动化 WCAG AA（`>= 4.5:1`）对比度单测回归验证。

| 语义令牌 | 浅色 | 深色 | 用途 |
| ----- | ----- | ----- | ----- |
| `solid_panel_bg` | `#F8FAFC` | `#151923` | 纯色模式主表面 |
| `text_primary` | `#090D16` | `#F8FAFC` | 正文高对比主文字 |
| `text_secondary` | `#1E293B` | `rgba(241,245,249,0.87)` | 次要文案与选中标签 |
| `text_placeholder` | `rgba(15,23,42,0.52)` | `rgba(226,232,240,0.50)` | 输入框占位文案 |
| `row_selected_bg` | `rgba(37,99,235,0.13)` | `rgba(255,255,255,0.14)` | 列表行选中背景（亮色模式增强对比） |
| `selection_bg` | `rgba(37,99,235,0.24)` | `rgba(96,165,250,0.34)` | 输入框文字选区高亮 |
| `accent` / `accent_solid` | `#2563EB` / `#1D4ED8` | `#60A5FA` / `#2563EB` | 选中条与链接 / 实心主 CTA 填充（搭纯白文字 `>= 4.5:1`） |
| `danger` / `danger_solid` | `#DC2626` / `#B91C1C` | `#FDA4AF` / `#DC2626` | 错误提示文字 / 实心危险 CTA 填充（搭纯白文字 `>= 4.5:1`） |
| `warning` / `success` | `#B45309` / `#047857` | `#FCD34D` / `#6EE7B7` | 警告与成功语义横幅、徽章 |

* **富文本自适应对比度钳制（`shared/rich_text.rs`）：** 预览外部复制的 HTML/RTF 前景色时，按相对亮度（BT.709）对目标背景做二分查找钳制，确保任何粘贴富文本在浅/深双主题下均满足 `>= 4.5:1` 可读性；截图与贴图画布内直输文字采用 `adaptive_inline_text_backdrop` 自适应半透光晕确保在纯白/纯黑画面上均清晰可见；贴图序号徽章与色值贴图复制按钮按背景亮度自动切换深/浅墨色。

* **几何尺寸与同心圆角体系：** 主面板 `480 × 440`，预览自适应宽 `140–380`、高 `40–440`，设置窗 `840 × 620`，边缘安全距离 `12`，光标间距 `8`。列表行密度在设置页「窗口」可调：**紧凑 `42px` / 标准 `48px`（默认）/ 宽松 `54px`**。严格遵守外大内小的同心圆角阶梯：主面板 `22px` → 预览气泡 `18px` → 浮层菜单/弹窗 `16px`（`RADIUS_POPOVER`）→ 设置分组卡片 `14px`（`RADIUS_CARD`）→ 列表行 `12px`（`RADIUS_ROW`）→ 卡片内嵌行/菜单项/图片内框 `10px`（`RADIUS_MENU_ITEM` / `RADIUS_IMAGE_INNER`）→ 胶囊芯片 `8px`（`RADIUS_CHIP`）。代码使用系统等宽字体。

* **可访问性与减动效（`prefers_reduced_motion`）：** 分类选中兼顾胶囊底与字重，键盘焦点统一采用 `1.5px` 空心内描边（`BoxShadow::inset()`，杜绝 GPUI 外投阴影在半透 `input_bg` 搜索框/输入框背后透出整片蓝色底），禁用态按钮同步降低透明度并移除手型光标与悬停高亮。推断来源显示「推测」，敏感条目与错误均附图标与本地化文字说明，禁止仅用颜色区分状态。跨平台统一读取 OS 减动效偏好（macOS `NSWorkspace.accessibilityDisplayShouldReduceMotion` / Windows `SPI_GETCLIENTAREAANIMATION`），经 `motion_duration_ms`（上限 `60ms`）与 `spring_for_motion`（切换临界阻尼 `SPRING_REDUCED_MOTION` 零回弹）收敛全部过渡动画；面板隐藏后停止绘制且即时调用 `drop_render_image` / `replace_render_image` 释放 GPU 纹理图集。

* **多语言布局弹性：** 顶部标签、设置项、底部快捷键提示与弹窗按钮必须按英文等长文案预留伸缩空间或自动省略提示，禁止固定窄宽导致英文截断、换行重叠或撑破布局。

* **液态玻璃与纯色双模式（`shared/liquid_glass/`）：** 默认提供可配置的液态玻璃材质（`liquidGL` / `Apple 球面折射`），切为「纯色无透明」时主面板、预览气泡、独立 OCR/翻译结果窗、浮层菜单与设置窗全部恢复为简洁不透明纯色表面。**Windows 端默认启用零闪烁实时穿透刷新（`SetWindowDisplayAffinity(WDA_EXCLUDEFROMCAPTURE)` + 后台 ~20 FPS 采集与 `backdrop_fingerprint` 静态帧跳过，关窗即停 0% CPU）**，并在设置页提供 Windows 专属「允许截屏/录屏捕获（关闭实时穿透）」开关（开启时先刷净底图切回快照兼容模式）。主面板、预览气泡、独立 OCR/翻译结果窗与设置窗在「跟随系统」模式下均依据正下方实时亮度（`ui_kit::resolve_adaptive_dark`，含 `[0.40, 0.54]` 滞回防闪烁）自动切换深/浅对比极性；主面板（4 处）与设置页（11 处）全部 `TextInput` 同步接收 `set_resolved_dark_override` 极性覆盖，确保液态玻璃背景翻亮/翻暗时输入框文字、占位符与光标始终高对比可读。设置窗口采用 macOS 26 Tahoe 风格布局（`220px` 高通透悬浮玻璃侧栏、彩色 `22×22` 分类图标徽章、`14px` 半透分组卡片与同心 `10px` 内嵌行）；卡片内主体与说明行统一经 `card_body_row` / `card_notice_row` 施加 `16×12px` 对称内边距与 `.min_w_0()` 防溢出约束，OCR 引擎选择行对齐 `radio_card_row` 几何（`mx(4) my(2) px(12) py(10)` + 悬停态），杜绝贴边与水平裁切；macOS 26+ 使用 `WindowBackgroundAppearance::Transparent` 避免与原生 `NSGlassEffectView` 叠加双层模糊（并在常规页向用户展示原生渲染说明 `SettingGlassMacNativeNote`），macOS ≤15 使用 `Blurred`，纯色模式使用 `Opaque`。**浮层菜单与分段/分类条统一折射真实自身 UI（穿透双态一致）：** 经共享 `shared/glass_controls.rs::StripLensSession`（传入 `StripCaptureParams`）在 Windows 按下第 2 帧截取无药丸轨道区域，在文字上方渲染真实 **Snell 连续边缘弯折 + RGB 色散 + 高光弧/焦散**（主面板、设置页与翻译分段条 `center_magnify = true` 启用 Apple 弧面微凸，macOS/Linux 降级为后置半透液态玻璃胶囊）；开关与滑块沿用纯数学 Snell 折射水滴。

* **共享液态玻璃控件底层（`shared/glass_controls.rs`）与截图/长截图/贴图/OCR 窗全线 Tahoe 液态玻璃（D33–D35 / D51–D52）：** 所有窄高悬浮工具岛使用设置窗同源 `render_frosted_dock_glass_bgra`（经无泄漏 `CachedDockGlass` / `resolve_dock_glass_surface` 缓存管理），独立 OCR/翻译结果窗采用主面板同源实时穿透 `RealtimeGlassProfile::FloatingPanel`（`RADIUS_PANEL = 22px` + 通透玻璃内卡片）；并统一复用 `GlassControlPalette`、`glass_resting_pill`、`render_glass_segmented_control` + `SegmentedDragController`（用于翻译引擎与目标语言双可拖拽 Snell 光学液态玻璃分段控件，松手才提交防中途重复请求）、`glass_action_button`（`Glass` / `Accent` 液态玻璃胶囊按钮）、`glass_drag_capsule_layer`、`glass_snell_droplet_layer`、`glass_slider_visual` 与 `StripLensSession`。在 Windows 上拖拽截图 8 槽工具轨道、属性分段药丸与粗细滑块时，统一执行 2 帧去药丸实拍（`capture_excluded = false`，0 `DwmFlush` 闪烁），渲染 `center_magnify = false`（中心严格 `1.00×` 零放大镜缩放、外缘保留真实 Snell 弯曲折射 + RGB 色散 + Fresnel 高光弧 + 底部内焦散）的顶层水滴，滑块轨道由上下净磨砂像素重建沟槽底色杜绝向左回拖残影。选区外阴影预览采用严格空心外投 `synthesize_exterior_selection_shadow`（选区内部 `alpha == 0` 绝不内渗）；贴图窗口外扩 `14px` 透明外边距（`PIN_SHADOW_PAD`）绘制双层悬浮阴影与深外框/浅内框双对比细描边，白底黑底均清晰分层且保持选区 1:1 像素对齐。

* **品牌应用图标与托盘徽标（D53）：** 应用主图标（`assets/Snipark.png` → 纯 Python 标准库 `scripts/gen_icons.py` 导出 Windows 16–256px 多尺寸 `assets/Snipark.ico` 与 macOS 16–1024px `AppIcon.icns`）与 32×32 超采样系统托盘图标（`snipark-platform::icon::tray_icon_rgba`）统一升级为「浅冰蓝连续超椭圆底 + 微倾钴蓝圆角卡 + 珊瑚红极简回形针」单主体品牌标（暂停监听自动切换低饱和灰蓝态），兼顾浅深色任务栏与 Dock 全尺寸辨识度。

* 视觉验收保留双主题与双语言（简体中文、英文）截图，包含长分类名、混合中英文、超长链接、图片、译文、窄屏和高缩放。测试只使用合成数据。
