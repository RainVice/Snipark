# 03 · 主题与视觉规范

默认跟随系统，可切浅色和深色。以下为首轮原型值，统一使用逻辑像素。主题只在一处定义，业务组件不写颜色、阴影、圆角或按平台复制样式。

| 语义 | 浅色 | 深色 | 
| ----- | ----- | ----- | 
| 面板 | `#FFFFFF` | `#191C22` | 
| 正文 | `#18212F` | `#F1F4F8` | 
| 次要文字 | `#526071` | `#B3BECC` | 
| 选中背景 | `#E4EEFF` | `#243D61` | 
| 强调与焦点 | `#1854B4` | `#90BCFF` | 
| 错误 | `#B42318` | `#FF9B95` | 

* 主面板 `480 × 420`，预览宽 `320`，边缘安全距离 `12`，光标间距 `8`。小屏优先缩短列表、收起次要提示，不挤压输入区。

* 间距 `4、8、12、16、24`。面板圆角 `12`，行圆角 `6`，行高 `44`。正文 `14`，辅助文字 `12`，应用图标 `20`。跟随系统字体缩放。代码使用系统等宽字体。

* 分类选中用下划线和字重，键盘焦点用 `2px` 描边。推断来源显示“推测”，敏感条目（如启用标注提示）与错误均附文字说明。禁止仅用颜色区分状态。

* 覆盖默认、悬停、焦点、选中、禁用、加载、空结果、权限不足和失败。普通文字对比度目标至少 4.5:1。无常驻动画，尊重减少动态效果。面板隐藏后停止绘制。

* **多语言布局弹性：** 顶部标签、设置项、底部快捷键提示与弹窗按钮必须按英文等长文案预留伸缩空间或自动省略提示，禁止固定窄宽导致英文截断、换行重叠或撑破布局。

* **液态玻璃与纯色双模式：** 默认提供可配置的液态玻璃材质（`liquidGL` / `Apple 球面折射`），切为「纯色无透明」时主面板、预览气泡、浮层菜单与设置窗全部恢复为简洁不透明纯色表面。**Windows 端默认启用零闪烁实时穿透刷新（`SetWindowDisplayAffinity(WDA_EXCLUDEFROMCAPTURE)` + 后台 ~20 FPS `GetWindowRect` 精确窗口坐标穿透采集与 `backdrop_fingerprint` 静态帧跳过，关窗即停 0% CPU）**，使主面板、预览气泡与设置窗均实时透显并折射下方动态视频、滚动网页与切换窗口；并在设置页提供 Windows 专属「允许截屏/录屏捕获（关闭实时穿透）」开关（默认关闭，开启时在解除穿透前先刷新净桌面快照，无闪烁切回快照兼容模式以供 PixPin/OBS 完整录制 Snipark）。主面板、预览气泡与设置窗在「跟随系统」模式下均统一依据正下方实时亮度（`resolve_adaptive_panel_dark`，含 `[0.40, 0.54]` 滞回防闪烁）自动在深色半透磨砂白字（压在深色 IDE/视频上）与浅色高通透磨砂深字（压在亮色文档/桌面上）间无缝切换，且设置页「液态玻璃实时预览」舞台内置微缩面板与气泡同样随所选底图预设自适应文字对比度。设置窗口采用 macOS 26 Tahoe 风格布局（`220px` 高通透悬浮玻璃侧栏、彩色 `22×22` 分类图标徽章、`14px` 半透分组卡片与 `7–13px` 纤细外缘折射倒角）；Windows 端在液态玻璃与纯色双模式下统一采用透明 DirectComposition 交换链（`WindowBackgroundAppearance::Transparent` + `DWMNCRP_DISABLED` + `DWMSBT_NONE`）配合 `20px` 柔影留白渲染 `18px` 抗锯齿平滑圆角（最大化时自动归零贴边）；macOS 26+ 使用 `WindowBackgroundAppearance::Transparent` 避免与原生 `NSGlassEffectView` 叠加双层模糊，macOS ≤15 使用 `Blurred`，纯色模式使用 `Opaque`（同时启用 `gpui_platform` 的 `font-kit` 特性以启用原生字体光栅化）。**浮层菜单与分段/分类条统一折射真实自身 UI（穿透双态一致）：** `snipark-platform::capture_own_window_region_rgba(raw, shadow_pad, scale, capture_excluded, local_subrect)` 在 Windows 实时穿透开启时经 `CAPTURE_GATE` 互斥锁 + 单帧 `WDA_NONE`/`DwmFlush` + `RestoreAffinityGuard`（`Drop` 无条件恢复）精准截取当前窗口自身像素（绝不读取面板背后桌面壁纸）。主面板下拉/右键菜单截取整张主面板交由 `synthesize_popover_glass_image` 模糊与边缘折射；主面板分类条与设置页分段控件在按下第 2 帧截取无药丸轨道区域，直接交由 `render_snell_lens_image` 在文字上方渲染真实 **Snell 连续边缘弯折 + RGB 色散 + 高光弧/焦散**（凸镜曲率 `dome_mag` 随「边缘折射强度」平滑联动：`0%` 为 `1.00×` 平面晶体、默认 `74%` 为 `~1.10×` Apple 弧面、`100%` 为 `~1.136×`；macOS/Linux 降级为后置半透液态玻璃胶囊）；开关与滑块沿用纯数学 Snell 折射水滴。所有液态玻璃控件与顶栏/重置按钮均接入统一 Q 弹弹性弹簧（`SPRING_GLASS_PRESS`，`ζ ≈ 0.40`；滑动 `SPRING_SLIDE_CAPSULE` `ζ ≈ 0.46` / `SPRING_TOGGLE_THUMB` `ζ ≈ 0.43`），实现按压果冻膨缩、跟手拖拽与松手过冲回弹；纯色模式保持利落短弹簧。

* **共享液态玻璃控件底层（`shared/glass_controls.rs`）与截图/长截图/贴图全线设置页级磨砂玻璃与真实 Snell 拖拽水滴：** 彻底消除窄高悬浮横条的放大镜畸变——`synthesize_dock_glass_surface` 改为调用设置窗同源的 `render_frosted_dock_glass_bgra`（核心全区 3 遍高斯磨砂、仅由 `min_dim` 约束的 `3.5–7.5px` 细光边、`<= 3.2px` 微柔边、YCC 提纯 + 斜向丝缎光幕、Fresnel 高光与贴边柔影，彻底移除按 `max_dim * 0.095` 拉扯的放大镜曲率）；同时从设置页与主面板抽离唯一公共交互控件原语 `shared/glass_controls.rs`（`GlassControlPalette`、`glass_resting_pill`、`glass_drag_capsule_layer`、`glass_snell_droplet_layer`、`glass_slider_visual`），供设置页分段控件、主面板分类条、截图主工具岛（`44px`）、8px 气隙属性岛、悬浮工具下拉菜单、右侧四控竖向胶囊、长截图底部悬浮条（`ScrollToolbarView` + 真实液态玻璃方向下拉列表）、独立长截图/图片液态玻璃编辑器窗口（透明 `18px` 圆角磨砂工作室壳 + `38px` 可拖顶栏 + 细描边立起画布，彻底告别纯黑底面板）及贴图迷你标注岛共同复用。**截图/编辑器全线拖拽水滴复用设置页同源真实 Snell 液态玻璃引擎（`center_magnify = false`）：** Windows 端按下拖拽 8 槽工具轨道、属性分段药丸（`[描边|填充]`/`[矩形|椭圆]`/`[框选|涂抹]`/`[2×|3×|4×]`）与粗细滑块时，统一执行设置页同款 2 帧去药丸实拍（`capture_own_window_region_rgba(..., capture_excluded = false)`，0 `DwmFlush` 闪烁），直接调用 `synthesize_segmented_lens_droplet(..., center_magnify = false)` / `synthesize_slider_lens_droplet(..., Some(strip), center_magnify = false)` 经 `glass_snell_droplet_layer` 在图标/文字/蓝条**上方**渲染通透 Snell 曲面液态玻璃水滴（中心锁死 `dome_mag = 1.00` **严格 1:1 零放大镜缩放**，外缘保留真实 Snell 弯曲折射 + RGB 边缘色散 + Fresnel 左上高光弧 + 底部内焦散 + 悬浮柔影；滑块轨道自动由上下 3.5px 净磨砂像素重建沟槽底色，向左回拖零旧蓝条残影；macOS/Linux 自动降级后置通透胶囊）。全线零垂直硬分割线、统一圆形高对比单色 `Icon::Copy` / `Icon::Check` 主按钮，并按双语文案与窗口可用宽度做精确防裁切弹性尺寸与窄屏自动紧凑缩放（杜绝右侧按钮或英文分段标签被裁切）。选区外阴影预览采用独立空心外投 `synthesize_exterior_selection_shadow`（选区内部 `sd_fg <= 0` 严格 `alpha == 0`），彻底杜绝 GPUI `BoxShadow` 阴影渗入选区内部。

* 视觉验收保留双主题与双语言（简体中文、英文）截图，包含长分类名、混合中英文、超长链接、图片、译文、窄屏和高缩放。测试只使用合成数据。
