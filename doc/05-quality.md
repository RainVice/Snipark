# 05 · 开发与验收硬约束

### 改动纪律

* 当前版本只有一个事实来源。定位错误归属，直接修正定义、类型、调用点和测试。禁止为错误签名加转发函数、同义别名、临时分支、重复解析或默认值掩盖错误。

* 不兼容旧数据、配置、快捷键或同步协议。不写迁移器、双读双写、旧字段回退、历史版本开关。仅保留当前格式标识和明确拒绝路径。不支持时停止，提示另建空库或选择其他位置。用户明确确认前不得覆盖、删除旧数据。损坏、权限不足、磁盘满都不得当作新库。

* 保留必要的双系统实现与权限处理。平台分支只在适配层，严禁散布系统判断。无真实使用者的接口、依赖、开关、注释掉的实现和过期测试同次删除。禁止提前搭未上线能力的骨架。

* 生产路径禁用无理由的 `unwrap`、`expect`、`panic`、忽略错误和全局 lint 豁免。`unsafe` 限原生边界，逐处写 `SAFETY` 说明线程、生命周期和释放责任。事件订阅、任务和缓存有明确所有者、取消及上限。

* 新依赖写明现有工具为何不足、许可证、包体影响及维护风险。锁定构建输入。变更应只有一个目的，可独立验证。不得借重构改无关行为。
  * **M7 录屏与可选 PP-OCR 依赖登记（D42/D44）：** ① `pure-onnx-ocr = "0.3.2"`（`Apache-2.0`，纯 Rust `tract-onnx`，零 C/C++ 运行时与 FFI，仅在用户主动下载模型后启用推理，安装包内置零模型权重；`[patch.crates-io]` `vendor/tract-linalg` 补丁消除 Windows `wmic.exe` 黑窗，`MIT OR Apache-2.0`，上游修复后移除）；② `image` 启用 `"gif"` feature（`MIT OR Apache-2.0`，纯 Rust 流式 GIF 编码，规避 FFmpeg/AGPL `gifski` 体积与协议风险）；③ macOS 绑定 `objc2-screen-capture-kit`、`objc2-av-foundation`、`objc2-core-media`、`objc2-core-foundation`（`0.3`）、`block2`（`0.6`）、`dispatch2`（`0.3`）（均 `Zlib OR Apache-2.0 OR MIT`，原生零体积调用系统 ScreenCaptureKit + AVAssetWriter + AVCaptureSession）；④ Windows 增量启用 `windows` `0.101` 的 `Win32_Media_MediaFoundation`、`Win32_Media_Audio`、`Win32_Storage_FileSystem`、`Win32_Devices_Properties`、`Win32_System_Com_StructuredStorage` features（零外部 DLL）。
  * **M5 局域网同步依赖登记（D45 / D46 精简）：** ① RustCrypto 纯 Rust E2EE 套件 `chacha20poly1305 = "0.11"`、`x25519-dalek = "3.0"`、`ed25519-dalek = "3.0"`、`hkdf = "0.13"`、`subtle = "2.6"`、`zeroize = "1.9"`、`rand_core = "0.10"`、`getrandom = "0.4"`、`base64 = "0.23"`（均为 `MIT OR Apache-2.0` 或 `BSD-3-Clause`，零自定义加密、零 OpenSSL/C 依赖，与锁文件 `sha2 0.11` / `cipher 0.5` / `chacha20 0.10` 对齐）；② `mdns-sd = "0.23"`（`MIT OR Apache-2.0`，纯 Rust RFC 6762/6763 局域网发现，无需 Windows Bonjour DLL，关闭时立即 `shutdown()` 释放端口）。远程同步依赖 `roxmltree`、`axum`、`tokio` 与 `snipark-server` 已于 `D46` 移除。
  * **E04 拼音搜索依赖登记（D47）：** `pinyin = "0.11"`（`MIT`，零传递依赖，`default-features = false, features = ["plain", "heteronym"]`，覆盖全部 Unicode 汉字及多音字全拼/首字母匹配，避免自维护不完整字表或引入体积庞大的 NLP 分词库）。
  * **第三阶段应用内更新与 CI 安全门槛（D48）：** 应用内更新（`snipark-application::updater`）零新增第三方依赖（复用工作区已锁定的 `ureq`/`sha2`/`hex`/`serde_json`/`url`）；新增 `deny.toml` 强制 SPDX 许可白名单（明确排除 GPL/AGPL/LGPL）、禁止通配依赖与未知来源/Git 依赖，并在 `.github/workflows/ci-package.yml` 新增 `security-and-hygiene` 独立任务执行 `cargo-deny`、`cargo-audit`、`cargo-machete` 与 UI 三向零互引校验。
  * **免费免 Key 机翻与 Windows WGC/D3D11 录屏加速（D49）：** 零新增第三方 crate；`snipark-translation` 复用工作区已锁定的 `serde_json` + `ureq`；`windows 0.101` 增量启用系统内置 `Graphics_Capture`、`Graphics_DirectX`、`Graphics_DirectX_Direct3D11`、`Win32_Graphics_Direct3D`、`Win32_Graphics_Direct3D11`、`Win32_Graphics_Dxgi`、`Win32_Graphics_Dxgi_Common`、`Win32_System_WinRT_Direct3D11`、`Win32_System_WinRT_Graphics_Capture` features（零外部 DLL、零包体外部依赖）。

* 每次交付查找已删除符号、重复入口、无用依赖、无效配置和悬空文档。测试失败修根因，不删有效断言，不通过加等待掩盖竞态。

### 合并门槛

GitHub Actions CI（`.github/workflows/ci-package.yml`）已接入三组并行门槛：① Linux `security-and-hygiene` 执行 `cargo-deny check advisories licenses bans sources`（策略见 `deny.toml`）、`cargo-audit`、`cargo-machete` 与 UI 三向零互引检查；② Windows 与 macOS 原生 CI 各执行 `cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets --locked -- -D warnings`、`cargo test --workspace --locked`（含**多语言字典键完整性测试**与 M4 图片契约测试）、`cargo build --workspace --release --locked` 与双端打包（Windows 启用 Authenticode 签名）。CI 不可替代桌面真机验收。缺少任一平台证据写“待验证”。

| 用例 | 验收 | 
| ----- | ----- | 
| 采集 | 两端各用编号文本每 100ms 复制一次，共 1000 次，目标零漏记、零错配。另做更快突发与延迟渲染大表复制，报告覆盖、漏记、错源、未知、重复和阻塞耗时，不能用总数替代逐条比对 | 
| 来源 | Chrome、微信、VS Code、系统文件管理器及 Windows 管理员权限终端逐一测试，含立即切应用和后台写入。常规前台来源正确数除以全部样本目标 ≥99%，未知计入分母 | 
| 显示 | 屏幕四角、负坐标、混合缩放、Dock、任务栏、全屏空间、拔屏、权限拒绝。窗口不闪跳、不出界，双窗联动不抢错焦点 | 
| 输入 | 中文组词、左右编辑、分类切换、按键冲突、改绑失败回滚、下拉筛选、无结果与焦点恢复 | 
| 多语言 | 跟随系统语言生效；切换中/英文后主面板、预览、设置页与托盘菜单实时更新无需重启；无硬编码残留、无布局截断 | 
| 数据 | 相同内容多来源、移除分类、重启、磁盘满、单条超限熔断、历史上限调小预览、附件失败、旧库只拒绝不修改。测试前后比对旧库字节 | 
| 隐私 | 敏感跳过开关默认关闭时正常记录并打 `is_sensitive` 标；开启开关或命中黑名单后不落盘；敏感条目外发翻译/同步被拦截 | 
| 翻译 | 3 家免费免 Key 提供商与目标语言切换（设置页 + 预览气泡 + OCR 右侧分栏）、旧配置未知提供商安全回退、禁用、离线、超时、限流重试、取消、乱序响应、切换条目、拒绝发送、敏感内容默认拦截 | 
| 解耦 | 04 图片契约测试通过，未引入截图依赖和额外权限 | 

### 性能预算

首轮目标，尚无实测。记录机器、系统、版本、样本大小和原始结果。两端 Release 构建各预热后跑 100 次，报告 P50 和 P95。热键到首帧 P95 ≤50ms，万条中文搜索到结果显示 P95 ≤50ms。区分冷启动。隐藏窗口静置 10 分钟，本地模式平均 CPU ≤0.2%，进程内存目标 ≤40MB，分别说明 Windows 工作集和 macOS 物理占用口径，另记 GPU 显存。72 小时循环复制和开关面板无持续增长。超标先分析，不擅自放宽门槛。
