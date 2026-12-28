# MyWubi — 跨平台形码输入法

<img src="assets/branding/mywubi-256.png" width="96" height="96" alt="MyWubi 图标">

MyWubi 是一个跨平台的形码（五笔、郑码、自定义形码）输入法引擎，提供 **Windows 版本**（基于 TSF 框架）和 Android 公开体验 APK。Android 已实现形码、拼音、英文输入、设置及码表/用户词库维护；ARM64 真机与部分联合验收仍未完成，当前为首次公开体验版本。

Android 构建、安装和 Windows 码表迁移见 [Android 开发与使用](android/README.md)，当前设备证据及未完成项见 [交付验收记录](docs/android-delivery-validation.md)。

六类特殊码表、日期时间快捷编码、全局候选位置及特殊输入备份见 [特殊输入使用说明](docs/special-input-guide.md)；当前实现与待验边界见 [SI 验收记录](docs/validation/special-input/README.md)。

### MI 功能为实验性

V0.7.0 的字词预测、本地模型、模型下载与试运行、预加载及可选 GPU 加速均为**实验性功能**。预测默认关闭，不改变编码候选排序；当前没有通过质量验收的推荐模型，不保证预测准确性或 GPU 净收益。

Windows 已实现统一轻量安装包及按需推理组件，模型权重另行下载或导入；正式组件资产尚未发布，当前公开包仍可直接体验词典预测。组件准备、构建与验收边界见[组件说明](docs/model-input-components.md)及[验收记录](docs/validation/mi36-39-review.md)。Android 新构建的标准 APK 内置 GGUF 后端，ONNX 运行库可在预测设置中按需获取，模型权重单独下载或导入。详见 [Android 预测组件与升级方式](docs/android-onnx-component.md)；可选 GPU 组件见[GPU 说明](docs/model-input-gpu.md)，不随标准包分发。CUDA、Android ARM64 真机及部分显示性能验收仍待补齐，ONNX GPU 暂不启用。

## 功能亮点

- **TSF 输入法引擎** — 基于 Windows Text Services Framework，支持完整的文本上屏流水线：组合编辑（Composition）、编辑会话（EditSession）、显示属性、中/英模式切换、按键透传与拦截
- **语言栏状态按钮** — 在 Windows 任务栏语言栏显示「中」/「英」状态指示，点击即可切换输入模式，与系统键盘开关实时同步
- **候选窗口** — 使用 GDI 渲染的透明分层窗口，支持字体样式、屏幕避让定位、16ms 定时器轮询刷新
- **设置程序** — 基于 egui/eframe 的图形化配置界面，可调整输入习惯、候选外观和码表，也可管理输入法、查看诊断日志
- **灵活的快捷键** — 翻页键（下一页/上一页）可自由映射为逗号、句号、减号、空格、方向键、PageDown/PageUp 等按键
- **组合键智能放行** — 自动识别 Ctrl/Alt/Win 等系统组合键并放行，不再干扰复制、粘贴、切换窗口等快捷键
- **大写字母编码** — 开启 CapsLock 后可直接输入大写字母参与五笔编码，无需手工切换
- **码表管理** — 支持码表目录化浏览选择、初始化导入和预览高亮
- **外观定制** — 可自定义候选框颜色（使用 Win32 原生颜色对话框）、内嵌 Noto Sans SC 字体
- **便捷安装** — 提供标准安装包（Setup.exe）和便携版（Portable.zip），支持自动更新
- **便携模式** — 自动检测便携模式（优先使用本地目录），否则回退到 AppData
- **TIP 生命周期管理** — 在设置程序中即可完成输入法的安装、启用、禁用和卸载
- **配置热重载** — 修改 `config.toml` 后输入法自动加载最新设置，无需重启或切换输入法
- **标点策略可配** — 支持「缓冲后原样上屏」和「立即上屏」两种标点输入方式
- **诊断日志** — 在 Windows 或 Android 的「设置 → 诊断日志」中查看最近记录，按关键词、时间、级别和来源筛选。可将当前结果或全部保留记录导出为 UTF-8 文本。

## 系统要求

- **操作系统**：Windows 10/11（64 位）
- **Rust 编译器**：1.80+（如自行编译）
- **可选**：中文语言包（简体中文，Windows 设置中安装）

## 快速开始

### 下载使用

从 [Releases](https://github.com/silevilence/MyWubi/releases) 下载最新版本：

- **MyWubi-win-Setup.exe** — 首次安装后，打开「MyWubi 设置 → 输入法管理」，以管理员身份重启设置，再点「安装输入法」。以后升级时，直接双击新版安装包即可保留已有注册和配置。已经打开的应用可能要重新打开，才会用上新版输入法。
- **MyWubi-win-Portable.zip** — 便携版，解压后以管理员身份运行 `settings.exe`，在「输入法管理」面板中安装

安装后按 `Win+Space` 切换到 MyWubi 即可使用。

### 从源码编译

```powershell
# 编译全部（Debug）
cargo build

# 编译全部（Release）
cargo build --release
```

### 打包发布

```powershell
# 首次打包时添加 32 位目标，供飞书等 32 位应用加载输入法
rustup target add i686-pc-windows-msvc

# Velopack 打包（生成 Setup.exe / Portable.zip / 增量包）
.\build.ps1

# 指定版本号
.\build.ps1 -Version 0.1.5

# 跳过编译（已有产物时）
.\build.ps1 -SkipBuild
```

产物输出至 `Releases/` 目录。旧版 `package.ps1` 仍保留，用于快速拷贝到 `deploy/` 的简易打包场景。

## Windows 托盘与后台输入

登录后，安装版可预先启动输入引擎。基础码表和已启用的用户词库先就绪，拼音、英文、反查索引和表情资源随后自动在后台加载。普通桌面程序共享这份资源。

右击通知区域的 MyWubi 图标可以打开设置、快速造词、重启引擎，或切换“登录时启动”。双击图标打开设置。在设置的“输入法管理 → 输入引擎”中也能切换“登录时启动”，与托盘菜单同步，更改立即生效。便携版也可从这两个入口开启。

“快速造词”直接打开自造词编辑框；要在输入中使用新词，请在设置中启用用户词库。重启会重新读取资源，并让仍在输入的编辑框在当前词结束后切换。

## 运行设置程序

设置程序可直接打开，无需管理员权限即可查看和修改配置。仅在「输入法管理」面板中执行安装、卸载等系统操作时才会提示提权。

```powershell
# 直接运行
.\target\release\settings.exe

# 独立皮肤编辑器，也可从设置中的「候选外观」打开
.\target\release\skin_editor.exe
```

设置按常用输入、候选外观、码表与词库、特殊输入、预测与学习、输入法管理、关于与更新分组。
配置修改统一点击「保存更改」或按 `Ctrl+S`；重新加载和退出会提示未保存的修改。
皮肤编辑器单独管理 Windows / Android 皮肤草稿，「导出皮肤文件」保存新文件，「应用到 Windows」立即更新输入法皮肤。
设置保存前会核对磁盘配置是否变化；皮肤编辑器应用前读取最新配置，保留其他设置。

## 测试

```powershell
# 运行核心引擎测试
cargo test -p core_engine

# 运行所有测试
cargo test

# 运行基准测试
cargo bench -p core_engine --bench dictionary_bench

# 两个桌面程序的文件操作回归：本地测试数据，无窗口、无下载
cargo build -p settings --offline --locked
.\scripts\test-settings-ui.ps1

# 另外自动渲染常用页面和小窗口，保存截图后退出，无需逐项点击
.\scripts\test-settings-ui.ps1 -Capture
```

操作接口、验收范围和界面审查记录见 [Windows 设置界面与自动化验证](docs/windows-settings-ui.md)。

## 配置文件

`config.toml` 位于程序所在目录（便携模式）或 `%APPDATA%\MyWubi\`（用户模式）：

- **基础设置**：候选个数、上屏方式、中英文切换键、四码自动上屏、标点输入策略
- **外观设置**：字体大小、主色、背景色、高亮色
- **码表设置**：系统码表路径、用户词库路径、精确匹配、模糊音开关
- **快捷键**：翻页键（下一页/上一页）、简码切换

## 项目结构

```
MyWubi/
├── Cargo.toml                  # 工作空间配置
├── config.toml                 # 全局配置文件（用户可编辑）
├── build.ps1                   # Velopack 打包脚本
├── package.ps1                 # 简易打包脚本（拷贝到 deploy/）
│
├── .github/workflows/
│   └── release.yml             # CI 自动发布流水线
│
├── core_engine/                # 核心算法层（纯 Rust，跨平台）
│   ├── src/
│   │   ├── lib.rs              # C-ABI 导出与公共 API
│   │   ├── config.rs           # 配置解析（serde + toml）
│   │   ├── config_path.rs      # 共享配置路径定位（便携/用户模式）
│   │   ├── dictionary.rs       # 码表解析与 Trie/二分检索
│   │   └── state_machine.rs    # 输入状态机
│   ├── tests/                  # 集成测试
│   └── benches/                # 性能基准
│
├── windows/
│   ├── im_engine/              # TSF 输入法本体 DLL
│   │   ├── src/
│   │   │   ├── lib.rs          # COM 服务器入口 & 引擎单例
│   │   │   ├── text_service.rs # ITfTextInputProcessor + 语言栏按钮
│   │   │   ├── candidate_window.rs  # GDI 透明候选框
│   │   │   ├── candidate_data.rs   # 候选框共享数据结构
│   │   │   ├── factory.rs      # IClassFactory 实现
│   │   │   ├── key_filter.rs   # 虚拟键码→InputEvent 映射
│   │   │   ├── reload.rs       # 配置文件热重载（notify 文件监听）
│   │   │   ├── screen_geometry.rs # 光标定位与屏幕避让
│   │   │   ├── file_log.rs     # 文件日志
│   │   │   └── guids.rs        # GUID 常量
│   │
│   ├── settings/               # 配置程序 exe（egui/eframe）
│   │   ├── build.rs            # 码表复制
│   │   ├── assets/tables/      # 构建时自动复制的码表模板
│   │   └── src/
│   │       ├── main.rs         # 入口（COM 初始化，不再强制管理员）
│   │       ├── lib.rs          # 模块导出
│   │       ├── app.rs          # SettingsApp 编排
│   │       ├── state.rs        # 全局状态容器
│   │       ├── save.rs         # 原子写入保存
│   │       ├── config_path.rs  # 委托给 core_engine 的路径定位
│   │       ├── color_picker.rs # Win32 ChooseColor 封装
│   │       ├── fonts.rs        # Noto Sans SC 字体管理
│   │       ├── vpk.rs          # Velopack 更新检查
│   │       ├── log.rs          # 日志初始化
│   │       ├── elevation.rs    # 管理员权限检测与按需提权
│   │       └── panels/
│   │           ├── basic.rs        # 常规设置
│   │           ├── appearance.rs   # 外观样式
│   │           ├── dictionary.rs   # 码表管理
│   │           ├── tip_manager.rs  # 输入法管理
│   │           └── about.rs        # 关于
│   │
│   └── tip_manager/            # TIP 生命周期管理库
│       └── src/
│           ├── lib.rs          # install/uninstall/enable/disable
│           ├── profile.rs      # ITfInputProcessorProfileMgr 封装
│           ├── registrar.rs    # 注册表写入与删除
│           ├── detect.rs       # 状态检测
│           └── guids.rs        # GUID 常量
│
├── tables/                     # 码表目录
│   └── wubi86.dict             # 五笔 86 版码表
│
├── Releases/                   # Velopack 打包产物
├── deploy/                     # 简易打包输出目录
├── docs/                       # 设计文档
└── CHANGELOG.md                # 版本发布日志
```

## 技术栈

| 组件 | 技术 |
| :--- | :--- |
| 核心算法 | Rust（no-std 友好） |
| 配置格式 | TOML（serde 序列化） |
| Windows 输入法 | TSF（`windows-rs` 0.62） |
| 候选框渲染 | GDI（`UpdateLayeredWindow`） |
| 设置界面 | egui / eframe（wgpu/DX12） |
| TIP 管理 | COM：`ITfInputProcessorProfileMgr` + `ITfCategoryMgr` |
| 无锁共享 | `arc-swap` + `parking_lot` |
| 日志 | Windows 使用 `log`，Android 使用应用私有文件，两端均按大小轮换 |
| 打包分发 | Velopack（Setup.exe / Portable.zip / 增量更新） |
| CI/CD | GitHub Actions（`.github/workflows/release.yml`） |

## 许可

程序代码采用 [MITNC-1.0](LICENSE)。内置码表保留各自许可：五笔 86 为 LGPL-3.0，拼音为 Apache-2.0，英文为 SCOWL 及其组件许可。来源、转换规则和完整许可见 [码表说明](tables/README.md)。

双平台发布流程及签名维护见 [发布维护说明](docs/releasing.md)。
