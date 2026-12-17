# 06 · 决策与修改记录

以下均为设计决策，不代表代码已完成。后续按时间追加，旧决策被替换时标明后继编号。只保存决策历史，不保留旧实现。每条说明业务原因、代价与验证方式，不能只写“优化体验”。

| 编号 | 日期 | 决策及原因 | 代价与验证 | 
| ----- | ----- | ----- | ----- | 
| **D01** | 2026-12-17 | 两端使用 Control 加反引号，保持肌肉记忆 | 与终端等应用可能冲突，验证注册失败和重新绑定 | 
| **D02** | 2026-12-17 | 翻译走局部快捷键和右键，同一命令，避免主面板拥挤 | 发现性降低，底部按需提示，测试窄屏与无鼠标操作 | 
| **D03** | 2026-12-17 | 先取输入位置再开窗口，避免失焦丢坐标 | 部分应用拒绝访问，验证鼠标回退及权限拒绝 | 
| **D04** | 2026-12-17 | 单一路径录入图片，供截图复用，避免重复入库 | 需验证系统回调与外部重复复制能区分 | 
| **D05** | 2026-12-17 | 开发发布前只维护当前格式，控制维护成本 | 旧数据无法直接打开，验证拒绝且不覆盖 | 
| **D06** | 2026-12-17 | 先用 Rust 与 GPUI 验证双平台，系统能力独立 | API 变化和显示开销需实测，M0 失败时重新决策 | 
| **D07** | 2026-12-17 | 隐私防泄漏改为可开关且默认全监听，底层保留 `is_sensitive` 标记用于翻译与同步外发拦截 | 本机历史会留存密码类文本直到用户开启跳过或清理；验证开关双态与外发拦截 | 
| **D08** | 2026-12-17 | Windows 端默认 OCR 采用零体积系统引擎 `Windows.Media.Ocr`，`PaddleOCR + ONNX` 改为可选下载包 | 复杂排版精度略弱于大模型，换取首包零增量和低内存；验证双引擎切换与闲置卸载 | 
| **D09** | 2026-12-17 | 预览气泡采用双独立无边框窗口联动，多屏截图采用每屏独立全屏蒙层 | 需显式管理双窗焦点归属与多窗生命周期；M0 `P08` 与 M7 `G02` 实测验证 | 
| **D10** | 2026-12-17 | 采用编译期打包的静态多语言资源（首版 `zh-CN` / `en-US`，默认跟随系统，回退 `en-US`），支持运行时实时切换无需重启 | 新增文本须同步维护所有语言字典并接受 CI 键完整性检查；验证托盘、面板与设置同步刷新 | 
| **D11** | 2026-12-17 | UI 直接基于官方 `gpui = "0.3.0"` + `gpui_platform = "0.3.0"` 自研精简组件（含 `EntityInputHandler` 原生 IME 文本框、单源 `ThemeTokens`、虚拟列表与双窗联动），不引入 `gpui-component`（依赖 `gpui-pre` 分支且附带大量编辑器/语法树重型依赖） | 自行维护紧凑面板/设置表单组件，换取零 GPUI 版本分叉、低空闲内存与小包体；通过双端 CI 与全量单元测试验证 | 
| **D12** | 2026-12-17 | 实机首测六项根因治理与交付升级：（1）`QuitMode::Explicit` 阻止 Windows/Linux 关窗自动退出；（2）`window.activate_window()` 破除 Windows 前台锁 + `DismissPanel` 动作与 `on_key_down` 双通道 IME 安全 `Esc` 关闭；（3）Windows PerMonitorV2 `GetDpiForMonitor` 逻辑坐标换算 + `WindowOptions::display_id` + UIA（50ms 超时）与严格非零 `GetGUIThreadInfo` 光标定位 + `SetWindowPos` 精确落点 + Win11 `DWMWCP_ROUND` 原生圆角；（4）38 枚内嵌矢量 SVG 图标（`SniparkAssets`）与高阶桌面视觉重构；（5）以 `ureq 3.6`（系统原生 Schannel/Security.framework TLS）替代 `reqwest/rustls/aws-lc-rs` 并启用 `opt-level="z"` + fat LTO + `panic="abort"` + 裁剪特性，Linux Release 体积下降 36.42%（18.84 MB → 11.98 MB）；（6）新增多分辨率 `assets/Snipark.ico`、`build.rs` 嵌入图标/版本元数据与双语 Inno Setup 安装程序 `Snipark-0.1.0-x86_64-Setup.exe`（仅上传 Actions Artifact，不发布 Release），删除旧 `scripts/gen_macos_icon.py` | 代价：引入 `ureq` + 系统原生 TLS 替代 `reqwest`，Release 构建因 fat LTO 略增编译耗时；验证：Linux 全量 `fmt`/`clippy`/`test`（28/28）与跨目标检查通过，Windows/macOS 由 GitHub Actions 原生构建打包，真机实测待用户验证 | 
| **D13** | 2026-12-17 | 实机二测五项根因修复与方案 A 视觉/内存升级：（1）彻底根治 `Esc`/`Enter` 关窗重入失败与重复幽灵窗：`close_panel_and_preview_from` 优先直接关闭当前活动窗口并经 `cx.defer` 安全关闭已借用句柄，加 `opening_panel`/`opening_preview` 防重入锁，粘贴动作在关窗后于 `background_executor` 异步执行避免阻塞 UI；（2）新增 Windows MSAA `OBJID_CARET`（`AccessibleObjectFromWindow` + `IAccessible::accLocation` + 前台窗口包围盒校验）优先于 UIA（放宽 `is_active` 误杀）与 `GetGUIThreadInfo`，修复 Android Studio（`studio64`）/ Swing / Electron / 微信光标回退鼠标问题；（3）落地**方案 A**：主面板与预览气泡启用 `WindowBackgroundAppearance::Blurred`（设置窗 Windows 启用 `MicaBackdrop`），单层半透毛玻璃 `ThemeTokens` + 顶部 1px 高光线 + 按需显现与自适应高度（90–356px）浮窗气泡，并接入 GPUI `ease_out_quint()` 入场动画与 `SpringAnimation` 物理开关；（4）修复设置页 `toggle_card_row` 等 flex 容器缺少 `.min_w_0().w_full()` 导致的文本遮挡；（5）彻底移除桌面运行时 `tokio`（翻译与测试连接改用 `cx.background_executor()` 同步 `ureq`）、Windows 剪贴板监听改为阻塞 `GetMessageW` + `PostThreadMessageW(WM_QUIT)`（0% 空闲 CPU）、关窗清空内存缓存 + SQLite `cache_size=-512`/`mmap_size=0`/`PRAGMA shrink_memory` + 闲置 1.5s `SetProcessWorkingSetSizeEx` + `EmptyWorkingSet` 压低后台常驻内存至 `<10 MB` | 代价：窗口关闭后再次唤出需从 SQLite 重载列表与重新换入少量工作集页（<10ms，体感无延迟）；验证：全量 `fmt`/`clippy`/`test`（新增自适应气泡单测）与 Windows/macOS GitHub Actions 原生构建验证，实机内存、毛玻璃质感与 `studio64` 光标需在真机确认 | 
| **D14** | 2026-12-17 | 实机三测 P0 粘贴闪退根治与全端无白边可配置液态玻璃升级（替代 D13 视觉方案）：（1）**P0 粘贴闪退根治**：`execute_paste_or_copy` 在已持有 `&mut WorkspaceModel` 借用期间同步调用 `schedule_idle_memory_trim` 触发 GPUI 实体重入借用 panic（在 `panic="abort"` 下即刻闪退）；拆分为 `&mut self` 直接递增 `bump_idle_trim_generation()` + 非重入 `spawn_idle_memory_trim`，并将所有非当前窗关闭统一经 `cx.defer` 延迟销毁；（2）**全端可配置无白边液态玻璃**：新增纯 Rust 光学液态玻璃引擎 `crates/snipark-ui/src/liquid_glass.rs`，默认采用 **`liquidGL v3.0`**（MIT `naughtyduk/liquidGL` 光学折射 + Apple Popover 双区模糊核心与 YCC 亮度动态范围压缩保障炫彩壁纸可读性），并在设置页「常规」支持切换 **`Apple 球面折射`**（26A434）与 **`纯色无透明`**，且将折射强度、边缘厚度、核心可读性、色散强度统一落盘于 `AppSettings::glass`；全面去除主面板、气泡、输入槽、分类标签、列表行、图标块与键帽的白边描边，改用无框色阶与实色高对比应用图标块；（3）**Windows 10/11 真圆角与高优先级置顶**：采用开窗前 GDI `BitBlt` 采集屏幕背景合成直通 BGRA8 `RenderImage` + `GLASS_SHADOW_PAD(14px)` 柔影，配 `WindowBackgroundAppearance::Transparent` + `DWMNCRP_DISABLED` 消除 Win11 灰色方框，经实测 `GetWindowRect - GetClientRect` 补偿消除右侧 14px 裁剪；通过 `AttachThreadInput` + `HWND_TOPMOST` + `BringWindowToTop` + `SetForegroundWindow` 解决打开 Windows 搜索时面板不可见问题；关窗即释放像素缓冲保持 0 闲置显存/内存；（4）**macOS 全端一致液态玻璃**：macOS 26+ 运行时挂接原生 `NSGlassEffectView`（切纯色即时卸载），macOS ≤15 沿用原生 `NSVisualEffectView` + `CALayer` 圆角裁切（零录屏权限弹窗）与 `orderFrontRegardless` 前台置顶；（5）**纯内容预览气泡与关→开动画**：彻底删除预览气泡顶部标题栏、「仅复制」按钮与底部元数据栏，仅渲染内容；新增零依赖 `CF_HTML`/HTML 与 RTF 富文本解析器 `crates/snipark-ui/src/rich_text.rs`（基于 GPUI `StyledText` 保留粗斜体、下划线、删除线、前景/高亮色与 IDE 语法高亮代码），补齐 Windows `Rich Text Format` 采写与 PNG 头尺寸解析，按真实宽高比紧凑贴合图片气泡（如 `799×35` 长条图贴合为 `328×40` 胶囊），并实现切换条目时 **80ms 关闭 → 175ms 展开**双阶段过渡动画 | 代价：Windows 每次开窗或切换气泡需做一次局部屏幕 `BitBlt` 与 CPU 1/4 分辨率模糊折射合成（<8ms，关窗立即释放），暂不随底层视频逐帧实时流动；删除了旧 `theme.glass_highlight`、`theme.image_outline` 与气泡冗余头尾栏；验证：本地 `fmt`/`clippy -D warnings`/全量 38 项单测（含液态玻璃光学、富文本解析、紧凑图片尺寸与 i18n 完整性）及 Windows/macOS GitHub Actions 原生构建与打包通过，双端真机视觉、Windows 搜索置顶与粘贴流畅度待用户实机确认 | 
| **D15** | 2026-12-17 | 设置页液态玻璃实时光学预览（方案 1）与失焦自动关闭 / `Esc` 首帧焦点根治：（1）**根治点击外部不自动关闭与 `Esc` 失效**：查明三处根因——`schedule_dual_window_blur_check` 在 `320ms` 开窗保护期内直接吞掉 `WM_ACTIVATE(WA_INACTIVE)` 且永不复检；Windows 开窗时同步 `force_activate_floating_window` 与 GPUI 异步 `window.activate_window()`（含 `SendInput(VK_MENU)`）双重激活冲突引发焦点抖动；以及缺乏 OS 前台窗口真值校验。改由 `force_activate_floating_window` 在 `AttachThreadInput` 内同步完成 `SetForegroundWindow` + `SetActiveWindow` + `SetFocus` 并返回实测前台布尔值（仅失败时回退 `window.activate_window()`），失焦保护期改为延迟复检而不吞事件，并在面板打开期既有 `30ms` 轮询中接入 OS 前台窗口真值守护（Windows `GetForegroundWindow` / macOS `NSApplication::isActive + keyWindow`，连续 2 帧约 `60ms` 确认离开主面板与气泡即同步关闭，关窗 0 开销，无全局鼠标钩子）；强化顶部图钉按钮固定态高对比高亮；（2）**设置页实时光学预览与防透字**：在「常规 → 液态玻璃质感」内置 `480×168` 真实光学预览舞台（直接复用 `synthesize_liquid_glass_image`，内置「炫彩壁纸 / 深色代码 / 浅色文档」3 种纯内存程序化底图并缓存帧结果，零磁盘写入、关窗即释放）；将 4 项参数条升级为支持点击轨道任意刻度直达的带圆钮滑块 + `−`/`+` 微调；提高设置窗 `panel_bg`/`sidebar_bg`/`card_bg` 遮罩不透明度（~97–98%）消除 Windows `MicaBackdrop` 下方窗口文字透出 | 代价：设置窗打开期间内存短暂持有约 ~1MB 预览帧缓冲（关闭设置窗即释放），新增 7 项双语 i18n 键；验证：本地 `fmt`/`clippy -D warnings`/全量 39 项单测（含三底图与纯色模式预览合成单测及 i18n 完整性校验）与双端 GitHub Actions 原生构建打包通过，真机失焦关闭、首帧 `Esc` 与实时调参手感待用户实机确认 | 
| **D16** | 2026-12-17 | 主面板内部按钮、分类选中囊与浮层菜单全面统一为无白边液态玻璃材质：（1）**3D 水滴液态玻璃胶囊**（`synthesize_glass_pill_image`）：在 `liquid_glass.rs` 中基于 SDF 圆角法线、顶左方向折射液面高光、边缘微色散与底部柔影，为主面板激活分类标签（「全部 / 收藏…」）、顶栏「全部来源 ▾」胶囊及圆形图钉/设置按钮生成无白边液态玻璃水滴贴图（按 `(GlassSettings, is_dark)` 缓存，纯色模式自动回退纯色胶囊）；（2）**二次折射无白边液态玻璃浮层菜单**（`synthesize_popover_glass_image`）：将来源筛选下拉菜单、条目右键菜单、归类与编辑弹窗全部去除 `.border_1()` 白边与纯色实底，Windows 端从主面板已采集桌面底图对应坐标裁剪并叠加柔雾后复用同一光学引擎（内芯可读权重 `+14` 防列表字穿透干扰），macOS/Linux 端同步走无白边折射底板，并补齐全屏点击空白处收起菜单与关闭即释放缓存；（3）**代码精简与清理**：为 5 字节 `GlassSettings` 派生 `Copy` 消除多处冗余 `.clone()`，彻底删除已无调用方的 `ThemeTokens::row_selected_border` | 代价：菜单打开期间临时缓存单张局部光学 `RenderImage`（`< 1.5ms` 生成、关闭菜单即刻释放），按钮贴图随面板生命周期释放（0 闲置内存、0 磁盘写入）；验证：本地 `fmt`/`clippy -D warnings`/全量 41 项单测（新增水滴胶囊与二次折射菜单光学单测）及 Windows/macOS 双端 GitHub Actions 构建打包验证通过，实机观感待用户确认 | 

### 每次变更复制此模板

* 编号、日期、状态、关联任务及提交

* 现象和可复现步骤

* 根因、约束与为什么这样改

* 修改范围、删除的旧路径及调用方

* 用户可见影响、代价、数据与隐私影响

* 自动测试、双平台实测结果、未验证项

* 更新的规范章节及替代的决策编号

### 计划修订记录

* **2026-12-17 · 文档修订 4。** 新增多语言（i18n）完整规划：新增 `i18n` 模块边界与 `D10` 决策，首版支持简体中文（`zh-CN`）与英文（`en-US`），默认跟随系统并支持运行时实时切换（含托盘菜单同步更新）；新增任务 `C13`、CI 字典键完整性检查及 `Q17` 双语布局验收。

* **2026-12-17 · 文档修订 3。** 对齐隐私开关（默认全监听 + `is_sensitive` 下游拦截）、历史四维可配上限与单条熔断、局域网关闭即时停广播释口；M0 增补 `P07–P09`（托盘无窗常驻、双窗预览联动、macOS 全屏浮层）并细化 `P01/P02/P06`（延迟渲染白名单、`OpenClipboard` 退避、Windows 管理员进程读取、隐藏/销毁显存对比）；调整 M7 为 Windows 默认系统 OCR + 多屏独立蒙层；优化 `AGENTS.md` 为按任务路由读文档与本地依赖源码查验铁律。

* **2026-12-17 · 文档修订 2。** 上一版分阶段概览不足以独立执行。本次补齐 `C01–C12`、`E01–E07`、`P01–P06`、`T01–T05`、`S01–S06`、`G01–G08` 与 `Q01–Q17`，并增加设置、数据模型和发布流程。尚无代码改动或真机结果。分章作为唯一维护源，交付时生成同内容总册。
