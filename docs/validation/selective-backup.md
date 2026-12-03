# 双端选择性备份与恢复验收

2026-12-03，Windows 沙盒中的 WPF 编辑框与 Android API 34 模拟器中的独立 EditText 交换了两份 `.mwb`。Windows 使用 UI Automation、系统按键和实际注册的 TSF，Android 使用 UIAutomator、独立验收应用和实际启用的输入法。两端应用备份都走产品的恢复接口。

| 操作 | 观察到的结果 |
| --- | --- |
| Windows 选中「甲乙」，把推荐编码改为 `aaq` 后保存 | 原文和选区保留。在原编辑框末尾输入 `aaq` 后得到「前甲乙后甲乙」，焦点仍在编辑框。 |
| Android 选中「甲乙」，把推荐编码从 `xxyy` 改成 `xxy` 后保存 | 原文和选区保留。用软键盘输入 `xxy` 后得到「前甲乙后甲乙」。 |
| Android 只从 Windows 包导入自造词 | 预览和应用均为新增 1 条。在独立编辑框输入 `aaq` 后得到「前甲乙」，光标在第 3 个字后。原有 `xxy` 和 `zz → 手机原词` 仍在。配置文件和已启用的九键拼音布局文件逐字节一致。 |
| Windows 只从 Android 包导入自造词 | 预览和应用均为新增 2 条。保留 `aaq`，只出现一次 `xxy → 甲乙`，配置文件摘要相同。输入 `xxy` 后得到「前甲乙后甲乙甲乙」，焦点和光标均正确。 |
| 分别导入并启用对方的码表 | Android 使用 Windows 方案的全码 `aazz / bbzz`，试算「甲乙」得到 `aabb`。Windows 使用手机方案的全码 `xxzz / yyzz`，直接确认生成 `xxyy`，再输入得到「甲乙甲乙」。 |

## 共享引擎与设置回归

- 自造词单独导出时，解包核对内容，未夹带调频或学习数据。已选的空类别和缺失类别分别处理。
- 按码表核对同名同内容复用、同名异表另存、主动替换和是否启用。仅恢复设置时核对本机有效引用。
- 从手机的 10 次学习开始，在已导入数据的电脑会话中实际选择候选 3 次，再导回手机得到 13 次。重复导入仍为 13 次，已计入词典的 26 分没有再次增加。三个选择均从实际候选列表「乙、甲」中选中「乙」。另测同分候选的手工调位、旧数据重叠时的显式选择，以及本机 `+5` 与包内 `-7` 的手工调频冲突。
- 空类别覆盖和过期预览有独立回归。破坏所选文件的内容会在写入前被拒绝。临时文件阶段注入空间不足、在第三个目标发布时注入权限错误，均核对原配置和词典、以及原本不存在的文件。
- 两端设置页均检查了默认不勾选个人数据。Android 设置页分别在竖屏浅色、竖屏深色大字体，以及横屏深色 1.3 倍字体下打开空的手工调频包。先取消并比对词典原文，再确认清空，只移除所选调频，原有自造词仍保留。文件 URI 从系统选取器回调处送入，本项未演练系统文件选取器。
- Windows 工作区单元与集成测试合计 708 项通过，11 项标记忽略。并行构建使一次 rustdoc 运行找不到已重建的依赖，单独运行 `cargo test --offline --workspace --doc` 通过。Android JVM 测试 23 项通过。

## 环境与复核

- Windows 使用 `cargo build --offline -p im_engine -p settings` 的调试产物。`settings.exe` SHA-256 为 `8ea841c853307fa48d1cebd9d28bc905925556162cc5d0f33ffc953848879d22`，`im_engine.dll` 为 `009072214d0efba40102f19547aea04688b738dc335833357b222cd7f8f00cca`。
- Android 使用独立应用 ID `org.mywubi.backupqa`，关闭可选模型后端，离线运行 `:app:assembleDebug :app:assembleDebugAndroidTest :app:testDebugUnitTest`。应用 APK 的 SHA-256 为 `c2f2ee40cbb2dab9b6ef1c53a082597dddf77343311aa9600143beb196e4c72a`。已核对 ARM64 和 x86_64 的 APK 内库与 Gradle 去符号产物一致。最终测试 APK 的 SHA-256 为 `cd4eb8a411e8b2e4fa341e42349676308a0cdba18efe834464740629a4e3eba4`。外部编辑器复用了本地已有的 acceptance-host APK。
- 在仓库根运行 `./scripts/windows-selective-backup/prepare.ps1 -Output <新的绝对路径>`，打开生成的 `test.wsb`。在已安装并启用验收输入法的模拟器上，运行 `./scripts/windows-selective-backup/exchange-android.ps1 -Results <验收目录>/results -Serial <模拟器序列号>`。沙盒接收回包后继续测试，成功后自行关闭。
- 初次 Android 验收被模拟器的 System UI 无响应弹窗挡住。关闭弹窗后，修正测试脚本对重复设置光标、重绘后的标签和屏外控件的处理。包用验收应用的私有缓存交接；不需要给系统共享目录增加权限。复用同一模拟器完成复测。
- 本次原始记录在 `target/backup-acceptance-final/results/`。其中 `checks.txt`、`transfer.txt` 和 `android-proof.json` 记录实际编辑框内容、导入结果和造词试算。`script-retest/` 保存最终 Android 交接脚本的两项通过记录，`android-ui-landscape-updated.txt` 保存横屏清空确认的通过记录。验收结束后已核验沙盒和测试模拟器均已退出。构建与验收使用已有 SDK、码表和依赖缓存，未下载测试资源。
