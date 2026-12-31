# 12 · 截图、贴图、OCR 与翻译

M4 只跑图片契约测试。以下任务在 M7 实现。截图作为独立生产者，可从托盘、主面板顶栏入口、全局快捷键和图片历史操作进入。取消截图不产生历史。

| 任务 | 开发内容 | 验收 |
| ----- | ----- | ----- |
| **G01 捕获** | Windows 验证桌面/WGC 捕获，macOS 验证线程安全 CoreGraphics Retina 捕获（含 10-bit/HDR XDR sRGB 规范化）。先获取目标画面再打开蒙层；**多显示器采用每屏独立全屏无边框蒙层窗口**，禁止单超大窗跨屏 | 首次请求权限（先调用 `CGRequestScreenCaptureAccess` 注册 TCC）、拒绝和重新授权（「已授权，重试」复检）有提示。受保护画面不尝试绕过 |
| **G02 选区** | 区域、全屏、窗口与子控件识别、拖动与微调、尺寸显示、`Esc` 取消 | 负坐标、混合缩放（如 100% + 150%）、跨屏接缝和 Retina 下用像素对照图验证无偏移、无模糊、macOS 无菜单栏下推与 Space 跳转 |
| **G03 编辑** | 16 项标注工具（矩形、椭圆、聚光灯、箭头、直线、折线、放大镜、画笔、荧光笔、文字、高斯模糊、马赛克、实色遮盖、序号、橡皮擦、选择）、颜色与线宽；撤销、重做、删除选中标注 | 以原图像素坐标保存，缩放后导出清晰。马赛克仅为视觉处理，敏感遮盖另提供实色覆盖并扁平导出 |
| **G04 输出** | 复制、保存文件、加入历史、贴图、OCR、翻译 | 用户选复制只产生一条历史（macOS 原子写入 PNG + TIFF）；只保存不擅自写剪贴板。最终图与预览一致 |
| **G05 贴图** | 多张置顶、移动、缩放、透明度、可选鼠标穿透、关闭与全部回收 | 穿透后仍能通过托盘恢复。关闭最后一张后释放图像资源与 GPU 纹理图集 |
| **G06 OCR** | **双端默认零体积系统原生引擎**：macOS 用 `Apple Vision`（带 `autoreleasepool` 释放），Windows 用 `Windows.Media.Ocr`（保留现有分词行为不改动）；**高精度可选引擎**：纯 Rust `pure-onnx-ocr`（`tract-onnx`）运行官方 `PP-OCRv6`（`Tiny ~6 MB` / `Small ~31 MB` / `Medium ~139 MB`），**默认不下载**，由用户在设置页主动下载（SHA-256 校验、临时目录原子发布、支持取消与删除、切换回系统引擎即刻卸载内存）。检测、识别、阅读顺序、复制文字 | 中文、英文、混合行、代码与低对比样本分别测字错率和耗时。默认引擎零安装包/模型增量；识别中/空结果/失败重试与复制反馈清晰可见 |
| **G07 历史联动** | 用户选中旧图片，可重新标注、识别、搜索识别文字、贴图、复制/翻译识别文字 | 编辑默认另存。OCR 关联原始 `(entry_id, content_version)`，写入 `ocr_results` 并更新 `search_index`，删除原图时级联清理 |
| **G08 截图翻译** | 一次框选、本地识别、预览识别文字、按授权翻译 | 复用第 10 章，云端只接收允许的文字，原图不出设备，服务失败保留 OCR 结果 |
| **G09 录屏（MP4 / GIF）** | 支持两种入口：① **独立全局录屏热键**（Windows `Ctrl+3` / macOS `⌃⇧3`，设置页可改绑或清除）及托盘「录屏」菜单——直接进入录屏框选模式，松手/回车即刻进入录制准备条；录制中再按热键立即停止保存，准备/倒计时中再按即刻取消；② 从截图蒙层工具条进入（PixPin 交互）。透明穿透边框 + 液态玻璃浮动工具条（格式切换 `MP4`/`GIF`、帧率/缩放/画质或最大边长下拉列表、鼠标指针、点击波纹高亮、3 秒倒计时、麦克风与系统声音开关——`GIF` 下禁用音频、暂停/继续/实时静音/停止/取消）；`GIF` 走纯 Rust `image/gif` 流式写临时文件（静态帧合并延时长、时长与体积熔断、`500 MB` 磁盘余量保护）；`MP4` 走 **Windows `Windows.Graphics.Capture (WGC) + Direct3D 11` 硬件区域捕获**（GPU `CopySubresourceRegion` 仅回读选区 Staging 纹理、原生光标捕获、静态帧复用，跨屏或旧系统自动无感回退 GDI）+ Media Foundation H.264/AAC + WASAPI，以及 macOS ScreenCaptureKit + AVCaptureSession + AVAssetWriter（零 FFmpeg）；录完落盘本地目录、仅写入文件引用到系统剪贴板（`CF_HDROP`/`NSURL`），并弹出紧凑液态玻璃确认窗（打开文件/打开文件夹/复制引用/关闭） | 取消无残留 `.part` 文件；上限或低磁盘空间触发自动封装保存并提示；SQLite 结构零变更 |

图片数据只在必要时复制，不经 Base64 在模块间反复往返。多屏截取先按各显示器独立换算像素，再按定义的输出比例组合。4K 原图、编辑历史和贴图纹理设总预算。复用静态画面，鼠标移动只更新选区和标注。默认按需 OCR，后台自动识别需用户开启，敏感条目跳过。

性能预算为截图热键到可操作蒙层 P95 100ms 内，固定测试图预热 OCR 目标 1 秒内，冷启动、4K 和多屏数据分开。

### 当前实现状态（D36–D53，2026-12-30 · 待双平台真机复测）

* **默认全局快捷键：** Windows 默认 `Ctrl+1` 截图 / `Ctrl+2` 贴图 / `Ctrl+3` 录屏；**macOS 默认 `Ctrl+Shift+1`（`⌃⇧1`）截图 / `Ctrl+Shift+2`（`⌃⇧2`）贴图 / `Ctrl+Shift+3`（`⌃⇧3`）录屏**（避开系统 Mission Control `⌃1`–`⌃9` 冲突），两端可在设置页「热键」改绑或清除；**截图蒙层活跃时按下全局贴图快捷键或点击工具条「贴图」按钮，统一走 `CaptureCoordinator::pin_active_overlay_selection`：导出当前框选区域（未框选时回退悬停吸附窗口），同步写入系统剪贴板与历史、1:1 原位贴图并关闭蒙层（提示 `ToastPinCopiedCreated`），无蒙层时继续贴系统剪贴板**。托盘菜单提供截图与录屏入口，主面板顶栏提供截图入口。
* **模块结构（三向零耦合）：**
  * `snipark-capture` 纯核心（零 UI/DB/OS 句柄，零 `#[allow(clippy::too_many_arguments)]`），包含 `ocr_model.rs`（`PP-OCRv6` 模型元数据与校验规格）、`recording.rs`（尺寸缩放/偶数对齐、码率估算、点击波纹与鼠标叠加、有界帧队列、流式 `GifStreamEncoder`）与 **`smart_mosaic.rs`（纯本地离线 OCR 文本框解析、7 类敏感信息规则识别——手机号/邮箱/身份证/Luhn 银行卡/IPv4/密钥令牌/URL、紧凑子框切分与命中测试）**。
  * `crates/snipark-ui/src/capture/` 拆分为：`controller.rs`（生命周期与窗口协调，含 `start_recording`、`handle_pin_hotkey` / `pin_active_overlay_selection`、`open_ocr_window_with_cached_text` 秒开缓存 OCR 窗、`run_ocr_for_smart_mosaic` 与 `configure_floating_window` 实时玻璃挂载）、`ocr_window.rs`（独立实时穿透液态玻璃「上源图 + 下左识别文字 / 右并排译文」宽屏 OCR 结果窗，默认卡片宽 `820px`、底部工作区高 `360px`、`RADIUS_PANEL = 22px`，支持缓存文本秒开零重识、Windows 20 FPS 实时背景穿透折射/拖动刷新与 macOS 原生 `NSGlassEffectView`、通透玻璃内卡片、3 家免费翻译引擎与 5 目标语言可拖拽 Snell 光学液态玻璃分段控件、即刻取消旧翻译防跳动 + 会话缓存、液态玻璃胶囊按钮及译文分栏一键收起）、`record_hud_view.rs`（液态玻璃录制边框、带下拉列表的控制条与录后确认/错误弹窗）、`shared_annotation.rs`（蒙层与贴图共用标注草稿/行内文字/绘制/图标原语）、`scroll_runner.rs`（长截图采集线程、`ScrollWorkerControl` 与权限提示窗 `PermissionPromptView`）、`overlay_view/{mod, session, input, docks, canvas}.rs`（支持 `recording_mode` 选区直入录屏、**截图全部 3 种脱敏工具共享智能打码：马赛克 `框选 | 涂抹 | 智能`、高斯模糊 `框选 | 智能`、实色覆盖 `框选 | 智能` 共用同一选区 OCR 缓存零重复识别，按当前激活工具生成对应模糊/实色/马赛克标注及一键「打码敏感项 (N)」（单撤销步）**、**一级工具分组下拉直接紧贴按钮覆盖在第二层属性条上方且展开时自动抑制主栏提示气泡**）、`pin_view.rs`、`scroll_hud_view.rs`。
  * `crates/snipark-platform/src/{macos_common, macos_capture, macos_ocr, macos_record, win_common, windows_capture, windows_ocr, windows_record, ppocr}.rs`：统一公共系统 FFI 与显式 `// SAFETY:` 契约；`windows_record.rs` 集成 `WgcRegionCapturer`（WGC + D3D11 硬件区域裁剪回读、原生光标控制、自动多屏/旧版回退 `GdiDibCapture`）。
* **macOS 零跳窗、零闪动、Retina 精度与内存安全：**
  * **抗 Space 跳转与全屏无菜单栏下移：** 桌面端以 `gpui::WindowingRequest::Headless` 启动（`Accessory` 策略，零 Dock 图标）；截图蒙层、编辑器、贴图、独立 OCR 窗、长截图/录屏框与工具条在 macOS 均以 `show: false, focus: false` 隐身建窗，蒙层剥离 `NonactivatingPanel` 并设为 `NSWindowStyleMask::Borderless` + `CGShieldingWindowLevel (1000)` + `NSWindowAnimationBehavior::None` + `setHasShadow(false)` + `setHidesOnDeactivate(false)` + `NSWindowSharingType::None` + `CanJoinAllSpaces | FullScreenAuxiliary | Stationary | IgnoresCycle`，定位完成后显窗并恢复 `makeFirstResponder(Some(view))`（零 24–38pt 菜单栏下移、零 Space 切换、零首键失灵）。
  * **线程安全 CoreGraphics Retina 采集与 HDR/XDR 兼容：** `capture_all_displays` 与 `capture_screen_pixel_rect` 全程脱离 `MainThreadMarker`（修复后台实时刷新安全问题），按 `CGDisplayCopyDisplayMode` 获取真实 Retina 缩放并采用 `max_scale` 统一虚拟物理像素原点，支持 32bpp BGRA 快路径及 10-bit/HDR XDR `CGBitmapContext` 8-bit sRGB 规范化；`current_cursor_physical_pos` 完整映射虚拟坐标；`send_scroll_wheel_at` 使用 `CGEventSource(Private)` + 空修饰符避免沾染按键状态；`autoreleasepool` 覆盖截图、OCR、保存面板（`level 26` 高于 `level 25` 贴图）、剪贴板与窗口枚举全路径，防止 ObjC 对象池内存泄漏。
  * **贴图单层透明、阴影边框与 1:1 HiDPI 原位对齐：** macOS 贴图窗锁定 `setAlphaValue(1.0)` 由视图单层控制透明度（根治 `alpha²` 过淡）；所有贴图窗口外扩 `PIN_SHADOW_PAD = 14px` 透明外边距承载双层柔和悬浮阴影 + 外深内浅双对比细边框（在纯白/纯黑画面上均清晰可辨，且标注画布与鼠标事件精确扣除 `14px` 边距）；从截图选区原位贴图时，按长宽比校验保留 1:1 逻辑尺寸（不随物理 DPI 放大或强缩 `720×540`，长截图拼接比例不同时自动保持原比例防压扁）；贴图滚轮缩放、长截图预览增长与工具条方向下拉在 macOS 改用保持左上角原位的 `position_floating_window`。
* **GPU 图集零泄漏、触控板手感与完整键盘/IME/UX 精修：**
  * 所有截图/编辑/贴图/OCR 结果窗/长截图/录屏/权限窗均绑定 `window.on_window_should_close`，确保外部关闭（`Cmd+W`/`Alt+F4`/`×`）与内部销毁同样调用 `release_gpu_images()` 释放全部 `RenderImage`（含 `StripLensSession` 与 `CachedDockGlass`）并清理协调器句柄；`TrackWheelAccumulator`（`14px` 步进阈值）彻底平滑 macOS 120Hz 触控板微步滚轮；全部匹配按键调用 `cx.stop_propagation()` 消除 `NSBeep()`；IME 组词中安全放行 `Esc`，退出行内文字编辑时自动清空并归还焦点。
  * **统一独立 OCR 结果窗（D41）与可选 PP-OCRv6（D42）：** 截图蒙层、贴图窗、长截图完成后点 OCR 以及剪贴板图片预览气泡点「在独立大窗查看」统一打开 `OcrResultWindowView`；默认走零体积系统原生 OCR（不修改 `windows_ocr.rs`），设置页可选按需下载 `PP-OCRv6` `Tiny/Small/Medium` ONNX 模型（SHA-256 校验、默认不下载、纯本地离线推理、卸载即释放内存）。
  * **画布内状态与取色精修：** 截图蒙层保留画布内悬浮状态提示药丸；取色器放大镜加宽至 `148px`、支持 `C`（HEX）/`Shift+C`（RGB）带色块 HUD 提示；工具分组小三角补齐 `SimpleTooltip`（`CaptureToolMore`，下拉展开时自动隐藏防遮挡）；比例锁切换触发 HUD 提示；右侧四控胶囊自动规避与主工具岛重叠；行内直输文字使用 `adaptive_inline_text_backdrop` 自适应光晕。
  * **贴图与长截图精修：** 贴图支持 `Cmd/Ctrl+C`、`Shift+C`（OCR）、`Delete/Backspace`、`+`/`-`/`0`、`[`/`]`；迷你工具栏 10 工具 + 字号 + 撤销/重做 + 完成全部配 `SimpleTooltip` 与紧凑色板选择（贴图窗按需求不加智能打码）；滚轮调缩放/透明度显示瞬态 HUD（`PinHudZoom`/`PinHudOpacity`）；支持主题感知与防溢出可滚动右键菜单（标注开关文案切换 + 穿透恢复提示）；长截图工具条方向下拉按实测药丸 X 定位，支持 `Space`/`R`/`↑`/`↓`/`Enter` 与实时状态提示（就绪/到达底部/未检测到滚动）。
* **保留的 D33–D35 核心特性：** Windows 零位移多屏蒙层、选区全程 8 手柄可调、严格空心外投阴影 `synthesize_exterior_selection_shadow`、异步非重入实时刷新、深度 UIA/AX 控件吸附、共享设置页级磨砂玻璃岛与 `1.00×` 非放大 Snell 拖拽水滴（`center_magnify = false`）、双向抗干扰 `ScrollStitcher` 与透明液态玻璃工作室编辑器全部完整保留。
* **待验证项：** Windows 与 macOS 双平台真机实测验证（含马赛克/高斯模糊/实色覆盖全系智能打码切换零重识、谷歌翻译 `clients5` 多通道回退与中文报错、预览气泡 440px 图文 OCR 完整显示与一键秒开 OCR 大窗、新品牌应用图标/托盘图标双端观感，以及 `D45–D52` 既有真机验收项）。
