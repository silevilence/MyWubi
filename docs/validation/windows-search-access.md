# 用户目录安装后的 Windows 搜索输入修复

## 2026-12-21 共享候选窗皮肤

后台读取当前副本的配置和皮肤，解析系统明暗与高对比度设置，解码选中的 Windows 图片。搜索框和桌面应用只接收绘制参数、图片样式和预乘 BGRA 像素。每个前端进程共用一条独立的外观管道，沿用输入管道的身份与副本检查。外观订阅不创建输入会话，也不延长后台空闲寿命。

- 图片按 1 MiB 分块，同一份像素供多个角色复用。前端校验参数、角色、切片、尺寸和 32 MiB 总预算，完整接收后一次性替换。损坏的更新保留上一份完整皮肤，首次加载失败回退到传统外观。
- 外观更新无需重新输入。后台断开时前端保留最后一份完整皮肤，重连后重新接收当前外观。输入、上屏和调序继续走原有会话。
- 复用下方构建命令和 `scripts/test-windows-shared-search.ps1`。脚本将仓库内的 `examples/skins/bamboo-windows.mywubi-skin` 复制到沙盒的私有数据目录。浅色测试用亮粉底色衬出竹纸纹理，用亮绿色标记选中项，方便从实际像素区分纯色回退与背景图。深色横排用深蓝纯色。两种布局还通过 MSAA 比较前两个候选的位置。

### 验收结果

在同一个断网 Windows 11 Sandbox 中复用本地 0.17.5 开发产物。仅在沙盒内模拟两种部署，未替换本机输入法。版本目录随复测轮次变化，以免复用仍被宿主加载的 DLL。

| 部署与通过轮次 | 搜索 PID（重开前 → 后） | WPF PID | 后台 PID（断线前 → 后） | 重连后搜索框全文 |
| --- | --- | --- | --- | --- |
| 调试版第 2 轮 | 5852 → 2236 | 4144 | 2064 → 3788 | 调试私词调序词 |
| 安装版第 3 轮 | 3224 → 3672 | 5472 | 7032 → 5944 | 安装私词调序词 |

- 搜索框输入 `ab` 后保持候选打开，深色横排切为竹纸竖排。后台记录了对应 PID 和皮肤包标识。把沙盒中的皮肤包写成无效 ZIP 后，原图与布局保留，空格提交“系统词”。恢复皮肤包后，编辑器同样显示竹纸竖排，切回深色横排后仍能右键调序、上屏“调序词”。原搜索进程和重开后的搜索进程都读到新排序。
- 后台断开后切回竹纸，重连前后搜索 PID 不变，恢复输入时新背景与竖排均生效。UIA 核对正文、焦点、空选区与末尾光标。配置、主表、用户词库和皮肤文件均未向应用包授予读取权限。没有单独实测 32 位宿主或切换系统高对比度。
- 调试版第 1 轮等待 WPF 窗口超时，安装版第 2 轮在窗口出现后过早查找控件。补充启动错误记录，延长冷启动等待并核对窗口加载时写出的进程号及 UIA 控件。按上表分别复测通过。原始证据在 `target/shared-skin/qa/results/trace.txt`、`we78-debug-2-*` 和 `we78-installed-3-*`，含截图、日志与 ACL。验收结束已关闭沙盒。
- 产物清单见 `target/shared-skin/qa/build.json`。x64 输入 DLL 的 SHA-256 为 `AC4D9855276B66B932DDBDFC47939BAC7AF65A157F1D6EFF96763064EA7ADE34`。两种架构构建通过，x64 仍有 COM 导出 LNK4104 警告。
- `cargo test --workspace --locked --offline --no-fail-fast` 通过 743 项、按原标记跳过 11 项。覆盖超过单帧限制的共享图片、恢复传统外观、缺失参数、越界尺寸、像素截断和传输中断。见 `target/shared-skin/workspace.log`。修改文件的 rustfmt 检查通过。`cargo clippy --locked --offline -p im_engine -p model_ipc --lib --tests --no-deps` 在未改动的 `factory.rs`、`text_service.rs` 报 9 处裸指针错误。追加 `-- --cap-lints warn` 复查，改动文件无诊断，见同目录 `clippy.log`、`clippy-warn.log`。

## 2026-12-21 共享引擎复验（WE-07、WE-08）

在一个断网 Windows 11 Sandbox 中，用本地 0.17.5 开发构建分别部署调试版和安装版的双架构固定入口、版本目录和独立配置。两次均经 `tip_entry.dll` 注册，用真实任务栏 SearchHost 和独立 WPF TextBox 验收。第 7 轮为通过记录，`0.17.11` 是为避开沙盒中已加载的旧 DLL 而使用的测试目录编号。未运行签名安装包或发布新版本，未替换宿主机日用输入法。

| 部署 | 搜索 PID（重开前 → 后） | 编辑器 PID | 后台 PID（断线前 → 后） | 重连后搜索框全文 |
| --- | --- | --- | --- | --- |
| 调试版 | 3068 → 4332 | 3372 | 4464 → 4976 | 调试私词调序词 |
| 安装版 | 3300 → 4900 | 5752 | 6596 → 4284 | 安装私词调序词 |

- 每次都先打开搜索框，后台缺席时 `ab` 原样输入且无候选。清空后等待 16 秒再提供并启动后台，原搜索进程第一次输入 `ab` 加空格即上屏“系统词”。`xy` 只命中本副本的私词。
- 在搜索中留下未确认的 `xy`，切到编辑器打 `ab`。后台日志中的同一引擎 PID 分别接入 AppContainer 和 Desktop 客户端。右键把第二候选“调序词”移到首位，空格上屏。回到原搜索进程和重开搜索进程后，首选和实际正文均为“调序词”，编辑器正文保持不变。
- 在私词之后再输入 `ab`，显示候选时结束后台。按 End 触发断线清理，旧候选消失，仅保留私词。启动新后台，在同一搜索框重新输入并确认，全文如表。各次搜索框 UIA 记录均为有焦点、选区长度 0、光标距末尾 0。操作中未观察到卡死或重复提交。
- 配置、主表、用户词库在启动前、调序替换后及重连后均只有当前用户、管理员组和 SYSTEM 的文件授权。新版不再添加应用包读取授权，也不主动更改旧版本已写入的 ACL。

### 接入边界

桌面管道保留完整性级别和程序路径校验。受限入口只由桌面所属的后台提供。管道名区分登录标识、Windows 会话和同目录助手路径。后台根据内核报告的客户端 PID 检查用户、登录标识、会话、完整性级别和容器令牌。受限前端验证管道所有者和服务器会话，无法从容器直接查询后台进程映像。安装副本通过名称分开，未把路径摘要当作进程身份证明。权限选择参考 [Windows 管道访问权限](https://learn.microsoft.com/en-us/windows/win32/ipc/named-pipe-security-and-access-rights)。

受限会话使用后台码表和已有排序，禁用个人采集、训练、预测和词频写入，禁止词库可用性查询及右键、F6 调序。前端仅传递输入范围许可，不取上下文正文。WE-08 验收时搜索框仅沿用基本字号和颜色，后续的共享皮肤验收见上文。未实测其他用户、并行登录会话或 32 位搜索进程。

### 复现与证据

从仓库根目录执行。脚本复用本地构建，在沙盒内生成合成词表，输出路径下的 `results/trace.txt` 记录真实选词和选区。验收后关闭本次沙盒。

```powershell
cargo build --locked --offline -p tip_entry -p im_engine -p settings --lib --bin settings
cargo build --locked --offline -p tip_entry -p im_engine --target i686-pc-windows-msvc
./scripts/test-windows-shared-search.ps1
```

本机记录在 `target/we78/`。沙盒的 `qa/results/trace.txt` 包括初始 UIA 焦点读取异常、受限目录访问失败、后台进程查询失败和 WPF 未获焦点。调整后在同一沙盒复测通过。见 `qa/results/we78-{debug,installed}-7-{engine.log,acl.txt}` 和 `qa/final-build.json`。运行时 x64 DLL 的 SHA-256 为 `0B8DB9C220CBF0DB8A4290ED0788AF9D96B58D635DD27267107DAA64D7606884`，后台程序为 `0472CE348503CEE30AE4C33171189DFA90EDAAFEBEA56F5321BE8D7AA54C506D`。

- `cargo test --workspace --locked --offline --no-fail-fast` 的单元和集成测试 740 项通过、11 项按原标记跳过。并行构建时三个文档测试目标遇到依赖产物不一致，单独执行 `cargo test --workspace --doc --locked --offline --no-fail-fast` 通过。分别见 `workspace.log` 和 `doctests.log`。
- 补修后 `cargo test --locked --offline -p im_engine -p model_ipc --lib` 通过 104 项、跳过 1 项，见 `retest.log`。补充副本隔离断言后重跑管道库 3 项通过，见 `ipc-final.log`。
- 严格 Clippy 检查仍有原有的文档空行、裸指针接口、冗余复制和类型转换告警，见 `clippy.log`。两种架构均构建成功，x64 保留原有的 COM 导出 LNK4104 告警。全程复用本地工具和缓存，无在线下载。

## 2026-12-19 复发排查与回归步骤

0.17.5 的 SearchHost 已经加载了正确的 DLL。只让 `user.dict` 缺少应用容器读取权限，保留配置和主表的读取权限，真实搜索框连续三次输入 `ab` 加空格均无候选，只留下原始字母或字母加空格。早期修复覆盖了 DLL 加载，但只验 DLL 路径和普通编辑器上屏仍会漏掉这种故障。

普通桌面程序通过后台服务输入。SearchHost 运行在应用容器内，使用进程内引擎，单独读取配置和码表。调序保存会原子替换用户词库，替换后的文件不会保留原文件的显式读取授权。过去主要靠打开设置恢复权限，后台服务和更新回调没有完整覆盖这条写入路径。加载用户词库失败后，旧版启动回退又合并同一个不可读文件，最终得到空码表。调试版另有启动顺序问题，早于后台服务启动时可能误用漫游目录里的另一份配置。

修复版在桌面服务启动及重载、安装和更新时准备活动输入文件的读取权限。搜索宿主遇到用户词库拒绝访问时暂用主表，初始码表不可用时在后台重试。调试版以固定入口记录的配置目录为准。未给搜索宿主授予写权限或桌面词频库的读取权限。

### 建议保留的验收场景

1. 使用独立 Windows Sandbox 和合成数据，主表设为 `ab → 系统词 10、调序词 8`，用户词库设为 `xy → 私词 10`。在普通桌面服务启动前，单独让用户词库不可读。确认真实任务栏搜索框显示候选，按空格后读回“系统词”。
2. 启动服务，核对配置、主表和用户词库的只读权限，旁边的未启用词库保持私有。用 WPF 编辑框右键调序，等文件被替换，再检查新文件。重新打开搜索进程，在搜索框输入 `xy` 加空格，核对正文、焦点和折叠在词尾的选区。
3. 为调试版和漫游目录准备不同的候选顺序，先打开搜索，再启动调试版服务。确认服务启动前不会串用漫游词库，启动后原搜索进程可以正常上屏。另测安装和更新回调，不预先打开设置来补权限。
4. 分开判断能否输入和候选名次。开启自动调频时，搜索应用容器有自己的选词计数。实测两边读取了同一份手工调整，但搜索框之前选过“系统词”，重开后它仍可能排第一。此次保留了原有调频设置。

### 本次结果

复用本地发布缓存，0.17.5 对照 DLL 的 SHA-256 为 `01004010210797405D8BAC96AE835D633C062CA45CFC2B732BA7CAB6351098B6`。修复后用 x64 调试构建，在同一断网沙盒内按正式版及调试版目录布置，直接注册测试 DLL，分别验收 SearchHost 和 WPF。通过了主表降级、延迟启动恢复、调序后的用户词上屏、焦点和选区检查，以及安装和更新回调。未制作或发布新的签名安装包。

运行 `cargo test --locked --offline -p tip_manager -p im_engine -p settings --lib --no-fail-fast`，176 项通过，3 项按原标记跳过。构建哈希和测试输出在 `target/search-repair-1219/`。其中 `results/trace.txt` 保留了修复前后记录和中途的自动化失败。首次 UIA 校验因系统控件报告进程号 0 而失败，改用 SearchTextBox 标识和实际加载模块核对。WPF 重试前显式取得编辑框焦点。真实调试版串用漫游词库的故障在修复后以同进程延迟启动用例复测通过。

## 2026-11-06 历史记录

日期：2026-11-06。基线：`152ea50` / 已发布的 0.7.2。验证环境为已有 Windows 11 Sandbox，未重建、未下载发布资产或模型。

## 现象与对照

在任务栏搜索中选择 MyWubi 后仍出现微软拼音候选。`tasklist /m im_engine.dll` 显示 Explorer 已加载 DLL，SearchHost 未加载。注册路径为 `%LOCALAPPDATA%\MyWubi\current\im_engine.dll`。

配置和活动码表已有应用容器只读授权，但 DLL 及其所在目录只有当前用户、SYSTEM、Administrators 的权限。只给 DLL 授权仍未恢复；同时给其目录和 DLL 添加非继承的读取/执行权限后，同一 SearchHost 加载成功，`a` + 空格上屏“工”。没有修改 DLL 内容、注册类别或 TSF 状态机来完成这组对照。

旧修复 `c102560` 的共享配置路径、数据文件 ACL、窗口归属和重新激活处理仍在。此次缺口是用户私有安装目录中的 **DLL 加载权限**，不是旧修复被删除。Windows 对应用容器访问资源同时检查用户与容器权限，参见 [Microsoft 的 AppContainer 文档](https://learn.microsoft.com/en-us/windows/win32/secauthz/implementing-an-appcontainer)。

## 实现

- 将已有的数据 ACL 实现移到 `tip_manager::app_container`，设置程序继续复用原来的只读授权行为。
- `prepare_tip` 对明确的 DLL 文件及其直接父目录授予 `S-1-15-2-1`、`S-1-15-2-2` 的 RX 权限，不增加写权限，不继承给兄弟文件，不修改用户目录的整体权限。
- TIP 注册前调用该步骤，错误时不继续写注册表。
- 设置程序普通启动及 Velopack 安装后、更新后回调重新准备权限，覆盖更新替换文件导致 ACL 丢失的情形。回调不进行 TIP 注册、不要求提权、不访问网络。

## 验证

1. 新增 DLL/目录权限回归测试先失败：DLL 只读权限值 `1179785`，所需 RX 为 `1179817`。修复后通过。
2. `cargo test -p settings -p tip_manager --lib --locked --offline`：31 项通过。包括无继承/无写授权、保留现有权限、DLL 替换后重新授权、无效路径不修改目录权限。
3. `cargo test -p im_engine --locked --offline same_com_service_can_activate_after_deactivation -- --nocapture`：通过。
4. `cargo clippy -p tip_manager --all-targets --locked --offline -- -D warnings`：通过。
5. 包含 settings 的严格 Clippy 被已有 7 条告警阻断，位于 `app.rs`、`model_catalog.rs`、`panels/dictionary.rs`、`panels/appearance.rs`；这些文件本次未修改。
6. `cargo build -p settings -p im_engine --release --locked --offline`：通过；保留已有的 COM 导出 LNK4104 链接告警。
7. 在沙盒独立的用户私有目录运行实际构建产物的 `--veloapp-install 0.7.2` 和 `--veloapp-updated 0.7.2`：均退出 0。每次从缺少容器权限的状态开始，结果均为目录/DLL 有 RX，兄弟 `settings.exe` 没有获得授权。
8. 将本地构建的 settings/DLL 复制到沙盒现有安装目录，保留旧二进制备份，运行更新回调，重启 SearchHost。确认 SearchHost 和新启动的 Notepad 均加载该目录的 DLL。
9. 完整码表实测：Notepad、搜索栏均以 `w` + 空格上屏“人”；搜索栏切到微软拼音再切回 MyWubi，以 `a` + 空格继续上屏“工”。截图：[记事本](windows-search-access/notepad.png)、[搜索栏切换后](windows-search-access/search-reactivated.png)。

原沙盒仍引用前次验收的两词 `wubi86.dict` 测试表。已备份原配置及测试表，并将沙盒改为使用本地已有的完整 `wubi06.dict`；该表从本地仓库复制，未下载。发布包自带的 `wubi86.dict` 本身是开发示例，未把它误记为完整码表。宿主电脑的配置、注册和输入法未修改。

本次验证范围是基础五笔输入、候选显示/上屏、宿主切换及安装更新授权。候选框在搜索宿主中的精确光标定位、模型预测在 AppContainer 中的功能不在本次修复范围内。

## 沙盒中的本地修复产物

保持版本号 0.7.2，本地修复构建，尚未发布新 Release。只对本地复制的两个修复文件核对 SHA-256，没有回下载已发布资产：

| 文件 | SHA-256 |
| --- | --- |
| settings.exe | `E0B91280CE3BAAD960FA8824E20C9DFE88A96B9E1081D8D1ACA4946C42DD85F1` |
| im_engine.dll | `CA72D8FB1988CB80A3C7576147AC59BF844BFC030F61C68118D1C2CD44408CBC` |

安装/更新回调记录在 `target/mi36-39-sandbox/output/search-lifecycle.log`；旧文件备份为沙盒安装目录内的 `settings.pre-search-fix.exe` 和 `im_engine.pre-search-fix.dll`。测试使用现有沙盒和本地缓存，结束后关闭本次启动的设置程序、记事本和浏览器。
