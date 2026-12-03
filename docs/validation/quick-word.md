# 双端快速造词与自动取码验收

2026-12-03。范围为 ROADMAP 中的 QW-01 至 QW-04。Windows 使用独立 Sandbox，Android 使用 API 34、x86_64 的 Pixel 5 模拟器和独立包名的系统编辑器。宿主的日常 Windows 输入法和连接的 Android 真机均未部署测试版。

## 取码与收词

- 单元测试覆盖二、三、四、五字词、词长范围重叠、无适用规则、缺字、码长不足和一字多码。五笔 86 同时验证四码与不足四码的单字全码，例如「中国」得到 `khlg`，「节日」得到 `abjj`。
- 使用 `aaaa 甲`、`bbbb 乙`、`cccc 丙`、`dddd 丁`、`efee 戊` 比较两端编辑器。在 Windows egui 控件和 Android 设置页面试算「甲乙丙丁戊」，取第 4 字的前两码得到 `dd`，勾选「取末字」后得到 `ef`，保存再打开仍得到 `ef`。
- 共享词库用例核对了同码异词、同词异码和重复保存。已有用户词条权重为 923 时，重复收词后词库内容逐字节相同。

## Windows 系统宿主

复用 `scripts/windows-expression-browser` 的 Sandbox 注册器和 WPF 编辑器，使用 `scripts/windows-quick-word/verify.ps1` 及同目录的第二个 WPF 宿主。测试配置开启用户词库，关闭唯一候选自动上屏。主码表设置 `phrase: { mode: wubi }`，包含 `aaaa → 甲`、`bbbb → 乙`、`aabb → 原词`。脚本在 Sandbox 内使用 `C:\Browser-App` 作为默认应用目录。本次在同一 Sandbox 的第二份应用目录复测最终 DLL。

1. 在 WPF 正文「前甲乙后」选中「甲乙」，按 Ctrl+Shift+W 打开面板，退格并按 Esc。返回后 UI Automation 读回原文及选区「甲乙」。
2. 把建议编码 `aabb` 改为 `aaq`，让测试用户词库路径临时指向目录以触发写入失败。恢复路径再按回车，用户词库中只有一条 `aaq → 甲乙`，正文和选区都保留。
3. 面板打开时切换到第二个 WPF 进程，两份文档均保持原文。在第一个编辑器末尾按 A、A、Q、空格，正文变为「前甲乙后甲乙」，焦点仍在编辑器，选区为空。
4. 无选区时在面板内粘贴、编辑编码并取消，宿主正文保持原值。选区检查读取 WPF 的逻辑选区，窗口失焦时的高亮外观由 WPF 管理。

最终 `im_engine.dll` 的 SHA-256 为 `88ea707afd7001f1e61750f8b021089db646863e5e0808eb9ff81d5be06abe0c`，`settings.exe` 为 `709611409137d0836740696f0b8de52eae3b4c29ed8968134840a74b56347c3b`。本机证据在 `target/quick-word-qa/results/` 的 `dll.json`、`checks.txt`、`passed.txt` 和 `saved-dictionary.txt`。

## Android 系统宿主

`QuickWordHostTest` 通过系统 InputMethodService 与独立 APK 中的原生 EditText 交互。从「特殊输入 → 快速造词」打开面板，读取选区「甲乙」，显示推荐编码及同码候选「原词」。取消、写入失败与重试后，逐次断言原文和选区。退格修改为 `aab` 后保存，词库仅新增一条，随后在同一编辑器用屏幕键盘输入 A、A、B、空格，断言最终正文和光标。测试还覆盖无选区时手填、切换宿主结束旧草稿，以及宿主有选区但拒绝提供文字时手填再取消。

`PhraseRuleEditorTest` 操作实际码表维护页面，通过系统辅助功能输入示例词、切换规则、保存并重新打开。安装包复用本地 Gradle、SDK、NDK 和原生库缓存，包含 arm64-v8a 与 x86_64。功能验收在 x86_64 上运行。最终应用 APK 的 SHA-256 为 `abeab619408809a06de8be39a02b12aaf3cf38c1ab42314ad9d658e80e582a41`，外部编辑器 APK 为 `069451e804f9998fdb36e5f8a94800c840571d3e2df9e02f591fb821e17cb544`。

屏幕回归复用了同一模拟器。深色、1.3 倍字体下，两项仪器测试均通过。快速造词从已核对的横屏状态启动；另外一次保持横向的码表维护页面也完成了规则编辑和重开试算。常规竖屏、浅色及默认字体下，同一套用例再次全部通过。记录位于 `target/quick-word-qa/results/rotation-state.txt`、`android-rotated.txt`、`rotated-final.txt` 和 `portrait-final.txt`，以各用例的结果分别判断。验证后已关闭测试模拟器与 Windows Sandbox。

## 构建与回归

- `cargo test --workspace --offline --locked --no-fail-fast -j 4` 的 Rust 普通测试为 698 项通过，11 项按仓库设置忽略。同一次运行的三个文档测试目标遇到构建缓存版本不一致，随后单独执行 `cargo test --workspace --offline --locked --doc -j 4` 全部通过。此前一次并行测试中既有的颜文字设置用例失败，单独运行和限制并发后均通过。
- 最终 TSF 库测试 `cargo test --offline --locked -p im_engine --lib` 为 97 项通过、1 项忽略。使用本机已有工具链执行 `cargo +1.96.0 check --offline --locked --target i686-pc-windows-msvc -p im_engine -p settings` 通过。
- Android 离线构建 `:app:assembleDebug :app:assembleDebugAndroidTest :acceptance-host:assembleDebug :app:testDebugUnitTest` 成功，23 项 JVM 测试通过。仅改 Kotlin 或测试时使用已有的原生库。
- 核心库 `cargo clippy --offline --locked -p core_engine --all-targets -- -D warnings` 通过。包含 Windows 依赖的严格 Clippy 仍被既有的 `windows/model_ipc/src/session_pipe.rs:266` 冗余单元值阻断。
- 验收使用本地表和缓存。开发期间为补齐五笔全码取码依据，两个取源请求取得同一锁定版本的 Rime 源文件，已核对摘要，仅保留一份。后续构建和验收均复用本地资源。
