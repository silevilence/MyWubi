# 日常输入习惯与自定义标点验收

2026 年 12 月 26 日完成 [IH-01 至 IH-04](../../../ROADMAP.md#日常输入习惯与自定义标点) 验收。Windows 使用 `15c87a8` 的 x64 输入法与设置程序，Android 使用 `51bbc79` 的调试包。后一个提交只改动 Android。测试使用本地码表、工具链、模拟器镜像和依赖缓存，没有下载测试资源，也没有更换本机日常输入法。

[使用说明](../../temporary-input.md) · [逐项实测数据与制品 SHA-256](evidence.json) · [审核结果](review.md)

## Windows

在禁用网络的 Windows Sandbox 中注册本次 DLL，核对 WPF 编辑器实际加载的模块及其摘要。共享引擎通过 `settings.exe --input-engine` 启动。合成键盘事件经过真实 TSF，用 UI Automation 读取编辑框，用 MSAA 读取候选。共 60 次核对上屏正文、编辑框焦点、选区折叠和光标末尾位置。另核对了选区替换、候选次序、失焦和语言栏接口。

| 任务 | 验收结果 |
| --- | --- |
| IH-01 | 同一五笔 86 码表下，`` `beijin `` 和 `` `1beijin `` 都显示 `beijin`，第一页依次为被禁、北京、背景、北京市、北京大学。`` `beijing `` 和 `` `bei'jing `` 都能选出北京，之后用 `a` 加空格输入工。另验证数字菜单、退格、翻页、Esc、自定义入口 `!` 和关闭直入。 |
| IH-02 | Shift + M 起笔，回车提交 `MyWubi`，接着输入工。Esc 保留已有正文。Ctrl + A 全选后可替换为 `X`，单按 Shift 仍可切中英文。自定义码表验证三档设置、CapsLock、大写首码与续码、无英文码表时提交原文。 |
| IH-03 | 直接输入得到 `123` 加半角空格或 `１２３` 加全角空格。快捷键本身不插入空格。编码中切换后数字和空格仍能选出工，临时英文仍提交原文。通过编辑器线程调用真实语言栏按钮的 `GetText` 和 `OnClick`，核对“中半／中全”与下一次输入。Shift + Space、Ctrl + Shift + Space、Shift + F12、Ctrl + Shift + F12 和禁用均已验证。 |
| IH-04 | 半角斜杠输出 `——`，全角输出 `／`。另测反斜杠、带 Shift 的按键、原样输出、单双引号独立交替、跨宽度配对、`3.14`、编码和翻页优先、临时英文保留 `M/^`、恢复默认及热重载。宿主拒绝写入后重试引号由 Rust 会话测试模拟。 |

切换编辑框时，两个临时模式都收起候选，新框可直接输入工。WPF 原框可保留 `bei` 或 `My`，回到末尾后分别得到 `bei工` 和 `My工`。按 Esc 会明确丢弃临时拼写。切换中英文、重载输入设置也清除了测试中的临时拼写。

Windows 设置使用 egui 事件测试取消、确认、写盘、重读及最小窗口 820 × 620 下的两列编辑，覆盖 100%、150% 和 200% 缩放。额外用 `settings.exe --automation` 读取隔离配置。没有在宿主系统注册或部署测试版。

## Android

在只读、无窗口的 Pixel 5 API 34 模拟器上运行 [InputHabitsHostTest](../../../android/app/src/androidTest/java/org/mywubi/InputHabitsHostTest.kt)。软键盘保留拼音按钮，通过 JNI 和系统 InputConnection 写入独立的 `org.mywubi.acceptancehost` 编辑框。

- 从外部编辑器读取 12 组正文、焦点和选区。依次验证临时英文及取消、返回五笔、拼音选北京、半角和全角的不同标点、成对引号、数字与全角空格。全选范围为 0 至 20，输入 `3.14` 后光标在第 4 位。热重载后得到 `3.14；`，网址框保持 `/.`。
- 竖屏浅色 100% 和横屏深色 130% 均操作了标点设置。写入 `——` 后恢复单项，确认无修改时只显示“确定”。再测试成对引号、取消、只保留双引号修改、读盘和恢复全部。横屏时实测页面为 2340 × 1080。记录中的控件坐标取自第一次打开的对话框。
- x86_64 实际运行，arm64-v8a 仅构建并核对包内原生库。Windows x86 也只验证构建。未测试实体手机。测试结束时还原默认输入法、已启用输入法、字号、旋转及主题，核对设置与启动前一致，确认模拟器和沙盒均已退出。

## 验证命令与结果

以下命令在仓库根目录运行。最初工作区测试通过 814 项，按项目定义忽略 12 项。三个文档测试目标首次因 E0463 缺少依赖制品而未编译，通过单独重跑全部 10 个文档测试目标确认恢复。审核修正后定向复测核心 171 项、输入法 116 项、桌面设置 14 项，另有 1 项需模型服务的测试按定义忽略。新增最小窗口测试后，两项标点界面测试均通过。各批次有重叠，未合计。

```powershell
cargo test --workspace --locked --offline --no-fail-fast
cargo test --workspace --doc --locked --offline -j4
cargo test --locked --offline -p core_engine --lib --test config_projection --test ffi_protocol --test semantic_events --test semantic_modes --test session_contract --test temporary_input
cargo test --locked --offline -p im_engine --lib
cargo test --locked --offline -p settings --test desktop_actions
cargo test --locked --offline -p settings --test desktop_actions punctuation_
cargo build --locked --offline -p im_engine -p settings
cargo build --locked --offline -p im_engine --target i686-pc-windows-msvc
cargo fmt --all -- --check
```

格式检查通过。x64 调试链接报告 LNK4104 警告。严格运行 `cargo clippy --workspace --all-targets --offline --locked -- -D warnings` 仍有 11 处错误，逐行追溯均早于本次改动。仅在命令行放行这四类既有诊断后通过。没有修改仓库的检查规则。

```powershell
cargo clippy --workspace --all-targets --offline --locked -- -D warnings -A clippy::not_unsafe_ptr_arg_deref -A clippy::clone_on_copy -A clippy::empty_line_after_doc_comments -A clippy::unnecessary_cast
```

Android 在 `android/` 下使用 `gradlew.bat --offline -PmodelBackends=false -PacceptanceHost=true`。已运行 `:app:testDebugUnitTest`、`:app:assembleDebug`、`:app:assembleDebugAndroidTest` 和 `:acceptance-host:assembleDebug`。Gradle 8.9 不能为 Rust 插件的 NDK 属性生成指纹，本次通过本地初始化脚本对 `cargoBuild*` 使用 `doNotTrackState`，由 Cargo 管理增量构建。仅修改 Kotlin 后使用 `-x cargoBuild` 复用原生库，核对两个 ABI 的原始库与复制件、去符号库与 APK 内文件摘要。

在已安装三个调试 APK 的专用模拟器运行以下用例。第二条命令运行前将字号设为 130% 并启用深色。两项测试和横屏专项均通过。

```powershell
adb -s emulator-5584 shell am instrument -w -r -e class org.mywubi.InputHabitsHostTest org.mywubi.test/androidx.test.runner.AndroidJUnitRunner
adb -s emulator-5584 shell am instrument -w -r -e layout_orientation landscape -e class 'org.mywubi.InputHabitsHostTest#punctuationSettingsConfirmCancelAndRestore' org.mywubi.test/androidx.test.runner.AndroidJUnitRunner
```

## 异常与复测依据

- Windows 最初的脚本缺少读取选中项的方法，且 PowerShell 将弯引号当作了脚本定界符。修正脚本后读取真实结果。清空编辑框不会自动清除前一次数字按键的状态，单独验证 `１/、` 后再隔离各项。部分拼音 `bei` 的首选为“被”，完整拼音再核对“北京”。
- Android 首次启动遇到系统界面无响应。恢复后复用同一实例。脚本改为跨窗口读取焦点，等键盘切回半角后再验证全选，横屏通过设置区自身的滚动操作定位入口。无修改仍提示保存属于产品问题，修复前新增断言失败，改用列表内容比较后通过。
- 本地原始记录在 `target/input-habits-qa/`。Windows 查看 `results/{second,symbols4,custom4,remap4,more,focus2,reloading}.txt`。其中 `second`、`more` 只采集后续脚本报错前已核实的部分，失败步骤另行复测。Android 查看 `android/{portrait-final,wide-final,settings-red,settings-green}.log`、`android/host-final.jsonl` 和 `android/{green-port,wide-final}.xml`。文件名 `portrait-final` 表示启动时的方向，实际输入期间系统切回横屏。竖屏设置结果取自 `settings-green`。构建与检查记录包括 `workspace.log`、`doc-retest.log`、`clippy-final.log`、`clippy-origin.txt`、`clippy-audit.log`、`android-audit.log` 和 `android-editor.log`。受版本控制的[数据摘录](evidence.json)只含测试内容、控件坐标和制品摘要。
