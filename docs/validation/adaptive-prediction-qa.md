# 上屏预测优化的构建和宿主验收

[独立回放与逐题得失](adaptive-prediction.md)测量预测本身。本页检查 Windows 和 Android 上屏后的实际行为。[验收记录](adaptive-prediction-hosts.json)保留构建摘要、输入框读数与测试状态，不含日常用户资料。

## 版本和环境

- 2026 年 12 月 24 日，本地版本 0.17.7。优化前的产品逻辑为 `ed4d86e`。评测工具基线为 `0503604`，排序和近期确认逻辑固定在 `377fe2b`。随后只调整测试、统计工具、注释和验收文档。
- 复用已有的 Cargo 和 Gradle 缓存、Android SDK 和 NDK、五笔码表、Qwen 2.5 词预测模型、Windows CPU 组件及 Android ONNX Runtime。先前本机没有固定修订的 UD 测试语料，下载一次并校验，之后均离线复用。没有下载第二份模型或发布包。
- 本地日志和控件证据根目录为 `target/pf-adaptive/`，下文使用相对路径。先运行宿主命令行检查，后进行隔离编辑框验收。没有向日常使用的输入法目录部署，没有在本机更改输入法注册。

## 核心和回放

| 项目 | 结果 | 本地证据 |
| --- | --- | --- |
| Rust 工作区 | 99 个测试套件合计通过 787 项，失败 0，默认忽略 12 | `workspace-v3.log` |
| 近期手动输入与排序 | 两项新增测试先失败，修复后连同原测试共 3 项通过，覆盖四种索引、右文、预测选词、临界位置和更新过期 | `weighted-red.log`、`weighted-green.log` |
| 个人库容量 | 单独运行 128 MiB 容量上限、淘汰、重启与继续输入，1 项通过 | `capacity-v3.log` |
| 回放生成和分组 | Rust 8 项通过，含手动启用的独立性测试。Python 7 项通过。15 组、204 份进程记录与原始文件逐项一致 | `example-final.log`、`shared-history-verified.log`、`all-verified.log` |
| 静态检查 | 格式检查通过。核心、个人、通用模型、设置、JNI 五个包的严格 Clippy 通过 | `format-v3.log`、`strict-clippy.log` |
| Windows 输入法 | 单独检查时把 lint 级别上限设为警告，计 12 条，集中在本轮未改动的 `key_filter.rs`、`factory.rs`、`text_service.rs` | `windows-lint.log` |
| 时序重复检查 | 对 13 项融合、2 项 Windows 会话、3 项预览用例连续运行 8 轮。144 次通过，未另计为独立测试 | `repeat-boundaries.log` |
| 真实 GGUF 推理 | 5 项通过，覆盖 CPU 打分分支隔离、词典外生成、停止和迟到、内存压力后恢复、已确认上下文、试用时配置不变 | `gguf-final.log` |
| Windows 设置测试 | 持锁预览可先给出回退结果，不等待锁释放。真实组件预览“北京”得到首选“市”，准备与预热 4,320.26 毫秒，预测 169.63 毫秒 | `preview-before-lock.log`、`locked-preview-green.log`、`preview-final.log` |

工作区主命令如下。默认忽略的 12 项不计入 787 项通过数。其中 5 项单独执行通过，包括个人库容量、本地 GGUF 导入试用、设置预览和两项进程生命周期测试。其余 7 项涉及 Vulkan、发布组件下载和安装、皮肤、版本升级和两套 COM 服务切换，本轮未执行。

```powershell
cargo fmt --all -- --check
cargo test --workspace --offline --locked --no-fail-fast -j 2 -- --test-threads=2
cargo test --offline --locked -p personal_input --test personal_flow maximum_store_capacity_recovers_and_accepts_new_input_after_eviction -- --ignored --test-threads=1
cargo clippy --offline --locked -p core_engine -p personal_input -p model_input -p mywubi_android -p settings --all-targets -- -D warnings
cargo clippy --offline --locked -p im_engine --all-targets -- --cap-lints warn
```

较早一次工作区测试遇到后台切换 Cargo 构建选项，三个文档测试找不到依赖。随后隔离同一构建目录中的不同测试命令，完整工作区复跑通过。预览遇到个人库被占用时会拖延显示的问题单独修复，保留失败与复测日志。

## 构建与资源复用

```powershell
$env:CARGO_NET_OFFLINE = 'true'
$env:MYWUBI_COMPONENT_CATALOG = (Resolve-Path 'target/pf-qa/components/components.json').Path
cargo build --offline --locked --release -p im_engine -p settings -p personal_input
$env:MYWUBI_TEST_GGUF = (Resolve-Path 'target/hexagon-validation/models/qwen25-words--q4km-v1/model.gguf').Path
$env:MYWUBI_TEST_MODEL_STORE = (Resolve-Path 'target/pf-qa/models').Path
$env:MI31_LOCAL_PACKAGE = Split-Path $env:MYWUBI_TEST_GGUF
cargo test --offline --locked --release -p model_input --features llama-cpp-2 --test generation_session_real --test llama_real --test trial --no-fail-fast -- --ignored --test-threads=1
$env:MYWUBI_PREDICTION_PREVIEW_CONFIG = (Resolve-Path 'target/pf-qa/windows/preview/config.toml').Path
cargo test --offline --locked -p settings --lib preview_using_packaged_worker -- --ignored --nocapture
./android/build-models.ps1 -Tasks @('--offline','-PacceptanceHost=true','--max-workers=3',':app:cargoBuild')
./android/build-models.ps1 -Tasks @('--offline','-PacceptanceHost=true','--max-workers=3',':app:assembleDebug',':app:assembleDebugAndroidTest',':app:testDebugUnitTest',':acceptance-host:assembleDebug','-x',':app:cargoBuild')
```

- Windows 的 DLL、设置、个人测试工具由本轮源码构建，CPU 组件使用现有的 0.17.7 本地包。核对组件文件和模型摘要后，仅将运行所需内容放入 `windows/source/app`。链接器给出了导出标志提示，`dumpbin /exports` 确认四个 COM 入口均可见。记录为 `win-release.log`、`stage.log`、`stage-qa.log`、`windows/exports.txt` 和 `windows/inputs.json`。
- Android 使用 JDK 21 和 NDK 27.2.12479018。第一条命令先构建 ARM64 和 x86_64 两份带模型支持的 Rust 库，下一条命令复用它们。构建日志为 `native-v3.log`、`android-assemble.log`。三份 APK 分别供输入法、设备端测试和独立编辑框使用。
- 三份 APK 的签名验证通过。两种架构的 Cargo 产物与 Gradle 合并前后文件分别核对，去除调试符号后与 APK 中库的 SHA-256 一致。JVM 测试 13 个套件共 26 项通过。见 `verify-apks.log`。Gradle 8.9 仍有已弃用构建特性的提示。

## Windows Sandbox

沙盒禁用网络和剪贴板。组件、测试程序、模型只读映射，单独的 `windows/results/` 保存回读结果。只在沙盒注册 DLL，独立 WPF 输入框通过实际 TSF 接收提交。UI Automation 读文本、焦点和选区，无障碍接口读候选。全部使用合成记录。两种前文各手动确认 50 次，真实训练出个人索引和两个网络标签。

**19 项编辑框检查、2 项模型服务检查全部通过。** 第一轮启动脚本固定等待两秒，启动稍慢时读不到编辑框进程号。此时尚未发出任何一项编辑框断言。确认启动记录与就绪记录的进程号相同后，在原沙盒原窗口执行检查。保留 `setup-error.txt`，脚本改为等待就绪和检查沙盒内退出码。

| 核对环节 | 实际结果 |
| --- | --- |
| 编码与首批候选 | 编码 `w` 仍依次是“明天去”“明天再去”。强、弱个人答案各等待 1.1 秒，已展示顺序不变。空格上屏的文字分别是“明天去图书馆”“明天再去图书馆”。 |
| 个人模式与缺失模型 | 词频、轻量网络、两路各自可用。数字选词、继续输入得到“明天去图书馆新编码”。通用包缺失时保留个人结果，Esc 能取消。门槛 100 时不显示低分词。 |
| 重复和失效 | 在“京”前插入“北”后，光标在两字之间，不再显示已存在的“京”。模拟其他进程轮换个人库的版本标记，旧结果不再回流，新请求能恢复。 |
| 真实通用模型 | 只开通用时给“明天去”补“出差”。打开三路后只显示“图书馆”，鼠标选中后读到“明天去图书馆”，焦点仍在，选区折叠到第 6 字后。个人未命中时“北京”补“市”，读到“北京市”。 |
| 切换与取消 | 保留预热模型依次切换词频、网络、两路、关闭个人四种方式。继续编码、移动光标或切换焦点后等待超过时限，不覆盖新的编码、文字或选区。 |
| 服务生命周期 | 主动模拟模型进程崩溃后重新服务。设置预热助手退出后，独立普通宿主第一次取得“市”约用 147 毫秒。等待 61 秒后仍可用，切换按需和预热时没有重复启动服务。 |

- 实际三路明确答案的界面观测为 158 毫秒，个人落空后用通用模型为 335 毫秒，各是一次观测，含测试发送按键、轮询与控件读取。不能与进程内回放的 P50 直接比较。首次按需模式下取得明确个人候选时没有观察到模型工作进程，预热状态打开三路时则有一个，抓取时工作集约 481 MiB。现场快照不能代替调用计数或进程峰值。
- 证据位于 `windows/results/first/` 的 `checks.json`、`modules.json`、16 张候选截图、各项配置和内存快照。服务检查见 `windows/results/services.json` 和两个测试日志。关闭后 `windows/results/cleanup.json` 确认编辑器退出，`windows/guests-after.json` 中沙盒列表为空，本次客户端已退出。

## Android 模拟器

在本机已有的 Pixel 5、API 34、x86_64 模拟器中，用只读磁盘、无窗口、无快照的方式一次完成。测试只访问指定的 `emulator-5592`。用 adb 安装三份本地 APK，复用 Qwen 2.5 q4km-v1 和 ONNX Runtime，核对设备上文件的 SHA-256。独立编辑框由 `acceptance-host` 提供，自动化测试经输入法服务和 JNI 走实际输入路径。ARM64 只验证构建和打包，未在手机上运行。

**按不同条件统计，17 项中通过 16 项。** 同一方法的深浅主题、不同连续生成词组分别计数。以不同线程数复测同一个失败不增加独立项数。计入复测后共 15 次启动测试、18 次用例执行，其中 16 次通过、2 次失败。依据每个用例的结果码和断言统计，不能只看测试进程的退出状态。下表证据均在 `android/` 下。

| 核对环节 | 结果和证据 |
| --- | --- |
| 个人排序与延迟轮询 | `route.log` 中 4 项通过。模拟词频依次推荐“大学”“市”，近期确认指向第二位，轻量网络也推荐“市”。经真实 JNI 融合后“市”排第一，有两个个人来源，报告显示“近期连续”，通用调用次数为零。覆盖轮询晚 90 毫秒、弱答案继续请求以及慢任务在 500 毫秒预算下超时。 |
| 试用与正式配置 | 试用后原配置保持不变。预加载真实 Qwen，CPU 4 线程，“北京”得到“市”，通用模型用时 621 毫秒，预加载 17,975.5 毫秒，合计 18,641 毫秒。见 `light-parallel-qwen.txt`。 |
| 个人采集与撤销 | 两组合成历史各 40 次。密码框不采集、不出候选，关闭采集仍可使用已有个人预测。横竖屏切换后核对焦点、光标和选区。实际读到“明天去图书馆查资料”，退格后读到“明天去图书馆查资”。见 `personal.log` 和 `personal-fusion-keyboard.txt`。 |
| 输入、兜底和模型释放 | 新编码和外部编辑会清掉过期候选，右侧已有“京”时不重复插入。缺少模型或分数过低时词典仍可选。ONNX 能打分、释放，内存压力后可以恢复。Qwen 冷启动超过 200 毫秒时回退词典。见 `policy.log`、`words.log`、`missing.log`、`low.log`、`onnx.log`、`residency.log`、`lifecycle.log` 和 `cold.log`。 |
| 通用补位和连续上屏 | 个人没有可用模型时，Qwen 在 CPU 3 线程下用 656 毫秒补“市”，回读“北京市”。另一次从“天气”开始，模型先后给出“晴朗”和“多云”，耗时 711、858 毫秒。每次都核对独立编辑框中的完整文本，句末停止预测。见 `qwen.log`、`books-generation-device.txt`、`chain-weather.log`、`host-generation-chain.txt` 和 `host-generation-chain-host.png`。 |
| 外观和恢复 | 默认浅色和深色 1.3 倍字号下检查了横竖屏与预览信息。控件树为 `light-prediction-controls.xml` 和 `dark-prediction-controls.xml`，另有同前缀的 `landscape.png` 和 `ranking.png`。见 `dark.log`。 |

### 未通过的“图书”连续生成

[原用例](../../android/app/src/androidTest/java/org/mywubi/PredictionHostTest.kt)在这个场景关闭个人预测，要求真实通用模型依次给出“图书 → 作者 → 出版社”。两次预热后都先成功完成“北京 → 市”，随后在“图书”处分别用 750 毫秒（3 线程）、912 毫秒（4 线程）返回“未命中”，状态显示“词典 · 命中”。两次都在 1,000 毫秒预算内。断言在选择“作者”前失败，无法验证后面的“出版社”。保留两次失败码 `-2`，未用其他词组的成功抵消。

[优化前记录](prediction-fusion.md)中同一模拟器的 3 线程推理也在 735 毫秒未命中。此轮没有更改通用模型生成实现、模型文件或这项断言。该场景没有经过个人排序，不能据此判断个人排序是否退化。日志为 `chain.log`、`books-generation-chain.txt`、`books-four.log` 和 `retry4-generation-chain.txt`。

下列命令用于已备好组件和独立编辑框的测试模拟器。复测把 `model_threads` 设为 4，另一个连续生成场景把 `generation_chain` 设为 `weather`。

```powershell
adb -s emulator-5592 shell am instrument -w -r -e prediction_host editor -e model_threads 3 -e generation_chain books -e class 'org.mywubi.PredictionHostTest#generatedDictionaryExternalWordsAppendInTheRealHost' org.mywubi.test/androidx.test.runner.AndroidJUnitRunner
```

准备、运行与恢复记录为 `android/device-hashes.txt`、`android/results.txt`、`android/original.json`、`android/restored.json` 和 `android/stopped.txt`。已恢复默认输入法、启用列表、实体键盘选项、字号和主题，确认本次模拟器退出。

## Standards

- 复核依据为仓库的 `AGENTS.md` 和本次约定。核心用 Rust 统一计算，平台只处理调度、传递证据和显示。没有改配置格式，旧模型缺省字段保持兼容。
- 前一轮建议正式计算时确认个人网络确实就绪，并让训练和排序共用近期门槛。已在 `0400f06` 和 `e5fdd73` 落实。启用网络的完整历史组若缺失网络会中止统计，少量历史组与禁用网络的组反向检查。
- 增量审查 `a366dda...53c53dd` 未发现硬性违规。第一项建议涉及历史去重。整份测试文件摘要不同，并不能保证训练历史不同。已在 `e16ebc8` 复原四份预定输入、核对全文摘要和四个训练窗口，增加同一历史搭配不同题目的反例。第二项建议涉及预览收尾注释。已在 `b6688db` 区分取消准备任务和释放当前工作进程。

## Spec

- 原调度在 Windows 端可能多等一次轮询。Android 端跨越等待窗口时可能在读取已到的个人结果前就启动通用推理，切换模型驻留方式也可能遗留旧模型。已在 `7f8686b` 和 `22929d8` 核对实际发起时机、处理取消和模型释放。
- 对“延迟”的复核发现，Windows 设置预览虽然结束计时，却可能被个人文件锁或子进程退出拖住。已在 `a1c4c69` 先发送结果，再异步回收。专门的持锁测试和真实组件预览通过。
- 增量审查确认四种索引都核对真实手动次数，排序加权不会重复计入累计门槛。未发现功能缺项或越界。唯一发现是“只有四份新历史可合并”以前依赖于选对目录。已修正并用四组实际数据再次校验。

最后一次增量审查中，Standards 为 0 项硬性违规、2 条建议，重点是训练历史去重。Spec 为 1 项发现，涉及误选历史的汇总风险。两项审查均已处理。
