# 04 · 模块边界与截图对接

Rust 单仓库，先按模块划分。只在实际独立构建、隔离系统依赖或已有复用时拆 crate。GPUI 负责呈现，SQLite 负责持久化。启动入口组装依赖。核心不引入 GPUI、数据库驱动或平台对象。

| 模块 | 唯一责任 | 禁止 | 
| ----- | ----- | ----- | 
| **domain** | 内容、分类、来源可信度、敏感标记、去重规则 | IO、系统句柄 | 
| **application** | 采集入库、查询、粘贴、翻译用例 | UI 控件、拼 SQL | 
| **platform** | 两端监听、读取快照、焦点、坐标、快捷键、托盘、全屏面板属性与粘贴 | 业务分类、数据库写入 | 
| **storage** | 事务、索引、附件生命周期、清理 | 读取系统剪贴板 | 
| **ui** | 输入状态、命令分发、双窗联动、主题、本地化渲染 | 自行读库、联网、判断同步策略、硬编码界面文案 | 
| **i18n** | 唯一多语言字典、系统语言检测、占位符插值与回退策略 | 引入 UI 控件、读写数据库 | 
| **translation** | 翻译请求、取消、错误映射 | 改写历史、隐式上传 | 
| **capture** | 像素缓冲、选区/窗口吸附、原图坐标矢量标注、扁平光栅化（含马赛克与实色遮盖）、滚动长截图拼接、OCR 阅读顺序与框选、贴图模型 | 引入剪贴板服务、SQLite、GPUI 或平台句柄 | 
| **sync** | 设备身份、E2EE 信封加密（X25519 + Ed25519 + HKDF-SHA256 + ChaCha20-Poly1305）、配对码验证与密钥轮换、HLC 逻辑时钟与冲突合并语义、mDNS 局域网发现与认证帧传输、WebDAV 不可变批次客户端、自建服务端客户端与安全文件传输 | 引入 GPUI、SQLite 驱动、读取系统剪贴板或明文日志 | 
| **server** | 独立自建同步服务端二进制（`axum` + `tokio` + `rusqlite`）：设备注册与撤销、密文批次提交/游标拉取、密文附件存储、SSE 变更通知（仅触发拉取） | 桌面端引用、索引明文内容、绕过令牌校验 | 
| **desktop** | 依赖装配、生命周期、后台任务退出 | 复制业务逻辑 | 

依赖朝向领域和应用用例。**剪贴板、截图/贴图与设置三大 UI 模块严格三向零互引**：`snipark-application`（`ClipboardService`）不依赖 `snipark-capture`，`snipark-capture` 不依赖 `snipark-application`/`snipark-storage`；`snipark-sync` 仅依赖 `snipark-domain`、`snipark-storage`（经窄持久化接口）与标准加密/网络库，不依赖 `gpui`/`snipark-capture`；`snipark-server` 为独立服务端可执行 crate，绝不被桌面端 `snipark` 链接。`snipark-ui` 按 `shared/`（含 `config_store`、`sync_store`、`translation`、`ui_kit`、`glass_controls`、`liquid_glass/`、`theme`、`icons`、`rich_text`、`text_input`）、`clipboard/`（含 `panel_view/`）、`capture/`（含 `overlay_view/`、`shared_annotation`、`scroll_runner`）、`settings/`（含 `settings_view/`）拆分，`snipark-platform` 将两端公共 FFI 与几何收口至 `macos_common` / `win_common`。公共配置/热键/设置窗状态收敛到中立 `shared/config_store.rs`（`AppConfigStore`），同步状态/控制收敛到中立 `shared/sync_store.rs`（`SharedSyncStore`），公共翻译收敛到 `shared/translation.rs`（`SharedTranslator`），`clipboard/`、`capture/`、`settings/` 彼此零互相引用，仅通过顶层装配层 `app_controller.rs`（`SniparkAppController`）以窄回调连接。禁止全局可变服务定位器、万能事件总线和一功能一套复制逻辑。所有面向用户的文案（主面板、设置页、托盘菜单、截图工具栏、贴图菜单、错误提示、权限引导）统一经 `i18n` 键解析，禁止在业务代码或 UI 组件中硬编码自然语言字符串。

### 数据流

1. Windows 用系统变化消息，记录剪贴板所有者和序列号。macOS 观察 `changeCount`，优先来源声明，结合前台应用切换时间作推断。所有者可能是代理进程。证据冲突标未知，来源不能作为安全认证。

2. 先检查暂停状态、应用黑名单和「跳过敏感/密码管理器内容」开关（**默认关闭**，即默认全部监听）。检测到系统敏感标记（如 macOS `org.nspasteboard.ConcealedType` / Windows `ExcludeClipboardContentFromMonitorProcessing`）时：若开关关闭，正常入库并记录 `is_sensitive = true`（用于下游翻译/同步拦截）；若开关开启，则直接跳过不落盘。需要读内容时，按**格式优先级白名单**读取（防止触发 Excel/Photoshop/Figma 等软件的延迟渲染卡顿，如图片只读最高优先级单份无损格式，不重复拉取 DIB/PNG/TIFF），并施加**单次读取超时**和**单条体积熔断上限**。读取期间版本改变丢弃旧拼接结果，重读最新版本。占用时有限退避重试，记录失败计数。避免图片压缩、OCR、网络阻塞监听。

3. 单一入库用例 `ingest` 接受内容、时间、来源、`is_sensitive` 及可选本次操作标识。文本与富文本表示保留，文件为引用，图像转自有像素或受控附件。内容去重按类型与有效载荷摘要，保留原始换行与格式。来源事件与内容分开保存。索引与关系同事务提交。

4. 记录、来源事件、分类、分类关系、附件与派生 `ocr_results` 分开建模（当前 SQLite 架构版本 `schema_version = "1"`，统一由 `search_index` 表支撑单字/双字中日韩与英文子串搜索，不维护冗余 FTS 影子表；拒绝旧版/未知版本且不修改原库一字节，对损坏枚举或时间戳严格 fail-fast 报错）。稳定 ID 不用行号。图片临时写入后原子发布，事务失败回收孤儿。删除时验证引用并级联清理 `ocr_results`。清理先排除固定记录。搜索覆盖中英文、文件名及已附加的 OCR 文本。

5. 自身写回优先匹配操作标识与系统版本。缺少标识时只在证据充分时抑制，禁止按固定时间吞掉所有复制。队列有界，满载有统计，不静默丢弃。日志不得带原文和摘要。

### 截图、录屏与贴图解耦契约

* `snipark-capture` 仅通过窄接口 `ScreenCapturePort`、`OcrEnginePort`、`OcrModelManagerPort`、`ScreenRecordingPort`、`SaveFileDialogPort` 访问 `snipark-platform` 的截图/窗口枚举/滚轮模拟/本地原生或可选 `PP-OCRv6` ONNX OCR/按需模型下载管理/原生 `MP4` 录制（Windows Media Foundation + WASAPI / macOS ScreenCaptureKit + AVCaptureSession + AVAssetWriter）/另存为能力；纯 Rust `GIF` 流式编码（`image/gif`）及录屏帧队列、点击波纹合成均收口于 `snipark-capture::recording`；全局贴剪贴板直接由平台适配层读取系统剪贴板（支持图片、文本、HEX/RGB 色值卡片），不调用 `ClipboardService`。

* 截图模块产出最终 `PixelBuffer` 后经 `CaptureHostCallbacks` 上报给 `app_controller.rs`；仅由装配层调用 `ClipboardService::ingest_internal_image`（走单一 `ingest` 路径，`SourceMethod::InternalAction`）。用户选择复制时写入系统剪贴板并复用自身写回抑制（只产生一条历史）；仅保存文件时不改写系统剪贴板。

* 屏幕录制（`GIF`/`MP4`）完成后直接落盘本地目录，仅向系统剪贴板写入文件引用（Windows `CF_HDROP` / macOS `NSURL`）并弹出独立液态玻璃确认弹窗，**不修改 SQLite `schema_version = "1"`，不把视频字节写入历史数据库**。

* OCR 按 `(entry_id, content_version)` 写入 `ocr_results` 并同步更新 `search_index` 检索文本，既不替换原图也不新建重复文本记录。结果晚到时若条目已删除或版本不匹配，事务内静默丢弃。

* 剪贴板历史菜单（贴图/重新标注/OCR）通过 `ClipboardHostCallbacks` 上报给 `app_controller.rs`，再读取附件字节交给 `CaptureCoordinator`，保持两端零耦合。`AppConfigStore` 仅持有中立 `Option<Arc<dyn OcrModelManagerPort>>` 供设置页管理可选模型下载/删除，保持 `settings/` 与 `capture/` 三向零互引。未触发截图/录屏时不得请求录屏或麦克风权限。
