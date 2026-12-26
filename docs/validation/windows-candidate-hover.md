# Windows 候选框鼠标与悬停验收

2026-12-26，WH-01 至 WH-03。代码基点为 `f36b634`，最终受测代码为 `5ea84b0`。在同一个断网 Windows 11 Sandbox（26100.8655，2278 × 1458，系统缩放 200%）内，通过已注册的 TSF 入口向真实编辑框输入。全部使用本地编译产物、安装文件与缓存，未下载测试资源，未更新宿主机日用输入法。

## 空白区与外侧点击

在独立进程里分别启动编辑框和计数按钮。让候选框显示在按钮上方，按窗口实测位置换算坐标，用 MSAA 确认空白处没有可操作的项目。依次在编码行页码右侧、前两个候选之间、左内边距及 `aaav` 的无匹配行悬停，各点一次左右键。每次检查下层鼠标移动和按键计数，核对前台窗口、编辑焦点、文本、选区、候选项及菜单状态。按空格后读回「工」，无匹配时按 Esc 后读回空串。

| 皮肤 | 宿主 DPI | 主体内左右键点击 | 下层误触 | 圆角外点击到达下层 | 阴影点击到达下层 |
| --- | ---: | ---: | ---: | ---: | ---: |
| 普通浅色 | 192 | 8 | 0 | 1 | 无阴影 |
| 竹影图片深色 | 192 | 8 | 0 | 1 | 1 |
| 普通浅色 | 96 | 8 | 0 | 1 | 无阴影 |
| 竹影图片深色 | 96 | 8 | 0 | 1 | 1 |
| 全透明底 | 192 | 8 | 0 | 1 | 无阴影 |
| 竹影图片深色，32 位宿主 | 192 | 8 | 0 | 1 | 1 |
| **合计** | — | **48** | **0** | **6** | **3** |

普通皮肤用 `plain`，竹影用 `mywubi.bamboo.windows@1` 的 `jade` 组件和宽度为 8 的阴影，透明底用 `#FFFFFF00`。192 DPI 是能感知 200% 系统缩放的宿主，96 DPI 是由 Windows 放大两倍的宿主，两者在同一台显示器测试。每次点主体外的圆角或阴影，下层都收到一次按下、一次松开和一次 Click。

## 选词、调序和特殊输入

用竹影皮肤在真实 WinForms TextBox 上复测。

- 左右键分别从候选拖到空白、从空白拖到候选、从第一项拖到第二项，均不触发上屏、调序或下层按钮。按住第一项时用逗号翻页，松开仍在新页，点上一页可以返回。
- 输入 `a` 后，左键点第二项和纯键盘右箭头加 Enter 都只提交一次「其」。输入 `aaa` 后用鼠标逐页从第 1 页到第 4 页，逐页返回并核对候选一致，再用键盘到最后一页。末项点击提交「𦾟」，光标位于第 2 个 UTF-16 代码单元之后。
- 对 `aaaa` 的第二项点右键，先用 Esc 取消，再移到首位，空格读回「恭恭敬敬」。重新输入确认顺序保留，恢复原首选「工」，取消后仍可继续输入。
- 用反引号、3、F2、F3、Home、右箭头和 Enter 进入颜文字。面板间隙左右键不选项，滚轮向下能改变可见项目，向上后列表恢复。F3、End、Enter 到最后一类「组合附加符」，Esc 后普通输入仍上屏「工」。

## 悬停后连续输入

使用五笔 86，候选数为 5，关闭预测、词频记录和自动调序。每轮先清空，键入 `a`，将鼠标移至页码右侧空白或首选「工」上。停留期间核对指针和候选窗位置，按空格后先读回一个「工」，再连续输入 14 组 `a` 和空格。两轮均直接核对宿主文本、前台焦点、选区长度为 0、光标位置为 15。另测移出候选框后连续输入两个字、Esc 取消后重新输入、切到其他窗口再返回后输入。

| 宿主 | 编辑框读回方式 | 空白悬停 | 文字悬停 | 两轮结果 | 移出 / 取消 / 切窗 |
| --- | --- | ---: | ---: | --- | --- |
| Edge 159.0.4402.78 地址栏 | UIA ValuePattern 与 TextPattern | 5229 ms | 5220 ms | 各 15 个「工」 | 通过 |
| 任务栏搜索框 SearchHost 2604.28014.500.0 | UIA SearchTextBox 的 TextPattern | 5222 ms | 5222 ms | 各 15 个「工」 | 通过 |
| 经典记事本 10.0.26100.8457 | WM_GETTEXT 与 EM_GETSEL | 5224 ms | 5220 ms | 各 15 个「工」 | 通过 |
| WebView2 159.0.4402.78 | 网页输入框的 value、焦点和选区 | 5225 ms | 5225 ms | 各 15 个「工」 | 通过 |

另用 32 位 WinForms 编辑框和 192 DPI 竹影图片皮肤复测空白与文字两种悬停，分别停留 5236 ms、5229 ms，两轮各读回 15 个「工」，焦点、选区和光标符合预期。移出、取消及切窗后均可继续输入。

四个指定宿主使用浅色普通皮肤和 192 DPI。每个进程只加载一份受测 DLL。沙盒未预装记事本，直接复用本机微软经典记事本和语言资源。连续输入期间没有通过切窗来恢复输入。

之前切换测试版本时，同一个 SearchHost 进程保留了两份 DLL。该轮在切窗返回后曾读回一次 `a `，两轮悬停输入均正确。保留该进程再测 5 次切窗，均正确。为隔离版本，在沙盒重启该搜索进程，核对只加载最终 DLL 后完成表中测试，再连续切窗 5 次，每次都读回「工」。单次异常的原因未确定。

### Edge 悬停诊断

用[仓库诊断工具](../../scripts/windows-edge-hover/build.ps1)对比本机缓存的 0.17.6 发行版和本次构建。0.17.6 用于观察早期 Edge 行为。本次开发基点本身已有 Edge 专用判断。按各自的 Edge 进程号和指针位置截取样本，下表是两个线程在悬停期间每秒的平均上下文切换次数。

| 构建 | 指针位置 | WM_NCHITTEST | Edge 线程 | 候选线程 |
| --- | --- | --- | ---: | ---: |
| 0.17.6 | 页码右侧 | HTTRANSPARENT | 174.5 | 224.1 |
| 0.17.6 | 首选字 | HTCLIENT | 151.6 | 224.9 |
| 本次构建 | 页码右侧 | HTCLIENT | 165.5 | 256.1 |
| 本次构建 | 首选字 | HTCLIENT | 155.0 | 255.8 |

每个位置各查询 3 次，Edge 均有响应。旧版在此环境也能完成连续输入，未复现原先的长时间忙循环或输入卡住。能确认空白命中结果发生变化，新版在本环境通过。此处不推断旧故障环境的性能改善。

## 测试中发现的问题

- 初版在有颜色的阴影处直接查询命中会返回 `HTTRANSPARENT`，但其他进程的按钮没有收到点击。分离装饰层后，同一位置的真实点击到达按钮。另测主动销毁阴影窗口后再刷新，修复前候选主体消失，修复后主体仍可见且能接收点击。
- 同一 WinForms 表单内，点击完全位于候选框外的按钮时，也出现过先结束编辑框组合、按钮只收到松开的情况。改用独立进程作为下层并核对完整按键和 Click，避免把宿主自身对按下事件的处理当成候选框拦截。
- 初版测试把按钮悬停变色及光标闪烁算作候选内容变化，虚拟化窗口还曾重复换算命中坐标。复测前让指针离开按钮并采集光标不同状态下的候选截图，要求点击后整张图与点击前某一张的 SHA-256 完全一致。向 Win32 发送物理坐标，向 MSAA 查询对应逻辑坐标。
- 64 位 PowerShell 首次未列出 32 位宿主的输入模块，TSF 日志已记录对应路径。改用 32 位 PowerShell 查询该进程模块并核对唯一 DLL 路径后，重新完成两轮输入和按钮测试。

## 构建和检查

复用本地 Cargo 缓存、五笔 86、Edge、WebView2 和已发布的 0.17.6 对照包。先构建输入法与设置程序，在同一沙盒注册固定入口并切换待测 DLL，按进程和文件哈希核对加载版本。

```powershell
cargo build --release --locked --offline -p settings -p im_engine -p tip_entry -p tip_manager
cargo build --release --locked --offline -p im_engine -p tip_entry --target i686-pc-windows-msvc
cargo build --release --locked --offline -p im_engine
cargo build --release --locked --offline -p im_engine --target i686-pc-windows-msvc
cargo fmt --all -- --check
cargo test --workspace --offline --locked --no-fail-fast -j 3 -- --test-threads=2
cargo test --offline --locked -p im_engine -p text_render --target i686-pc-windows-msvc --no-fail-fast -j 2 -- --test-threads=1
cargo clippy --offline --locked -p im_engine -p text_render --all-targets --no-deps -- -D clippy::perf
```

- 两种架构均构建成功，x64 保留 COM 导出警告 LNK4104。格式检查通过。工作区 794 项通过、12 项跳过，i686 专项 130 项通过、1 项跳过，均为 0 失败。
- 交错构建时曾有 3 个文档测试目标找不到依赖。分开执行后工作区全套通过，见 `checked-workspace.log`。i686 日志为 `final-x86.log`。
- Clippy 在未改动的 `factory.rs` 和 `text_service.rs` 报告 9 处 `not_unsafe_ptr_arg_deref` 错误。仅追加 `-W clippy::not_unsafe_ptr_arg_deref` 后复查通过，本次修改文件无诊断。见 `checked-clippy.log` 与 `checked-clippy-audit.log`。

## 本地证据

以下路径均相对于工作区本地的 `target/wh-acceptance/`，原始日志和截图留在该目录。

- 使用 0.17.7 源码版本，x64 `im_engine.dll` 的 SHA-256 为 `A9CDB518AD9E796821B13830CCC67A24B7FAE4B31829F031EABA931A6BFA0812`。沙盒中 `0.17.72` 仅用作独立测试目录，避免占用上一轮已加载的 DLL。
- 运行命令见 `guest-commands.log`。在 `results/hosts72/` 下，`results.json` 记录文本、焦点、选区和光标，`trace.txt` 记录停留时间和 DLL 路径，`*-15.png` 和 `*-15-uia.json` 是相应截图和控件树。
- 切窗异常及复测见 `results/editors-final/`、`results/swap-mixed/` 和 `results/swap-clean72/`。旧版诊断文件为 `results/main/MyWubi-Edge-20261226-091828-6632.txt` 中的 Edge 进程 2500 段。新版为 `results/hosts72/MyWubi-Edge-20261226-094921-2768.txt` 中的进程 2584 段。统计见 `probe-final.json`。
- 32 位 `im_engine_x86.dll` 的 SHA-256 为 `99A8118030748C97ACBC306B37A87D35DBD6059EE24B682B33D19E28B5B0FBCD`，`settings.exe` 为 `DEF434B8140D04C7C0D71D8BCA497737B963435301AAA81C4FAC9F18523E81B8`。
- 按钮、交互和 32 位宿主的证据分别在 `results/buttons72/`、`results/actions72/` 和 `results/native-check72/`。每组的 `trace.txt` 记录候选项、窗口、计数和对应操作，`*.png` 保留操作前后截图。阴影问题复现见 `results/isolate1/trace.txt`。
- `check_results.py` 从日志、控件树和截图重新核对结果，汇总到 `verified.json`。本次测试结束后关闭测试程序和沙盒，`guests-after.json` 确认沙盒列表为空。
