# 一加 Ace 6T 的 GGUF 预测验证

2026-12-02 在 PLR110（SM8845、Android 16、arm64-v8a）上用独立包名 `org.mywubi.hexagontest` 验证。系统构建号为 `B.4e3afc0-29110c5-291e3c2`。NNAPI 只列出了 CPU 参考驱动。llama.cpp b11429 通过 FastRPC 打开 v81 DSP 运算库，六轮预测累计收到 **3,161 批** DSP 运算回报。

| 固定前文 | 仅 CPU（毫秒） | CPU + Hexagon NPU（毫秒） | 两者输出 |
| --- | ---: | ---: | --- |
| 北京 | 1,014 | 1,122 | 均超过 1,000 毫秒预算 |
| 天气 | 239 | 585 | 晴朗 |
| 明天去 | 228 | 636 | 出差 |
| 北京 | 236 | 651 | 市 |
| 天气 | 241 | 795 | 晴朗 |
| 明天去 | 217 | 676 | 出差 |

线程数 2，每次取 1 个候选。CPU 加载耗时 2.05 秒，Hexagon 加载耗时 4.80 秒。按固定样例结果，自动模式保留 CPU。随后通过键盘使用的原生预测接口提交“北京”，收到“市”和实际设备 `CPU`。这些时间测到候选返回为止。为保留日常手机的默认输入法，未测真实宿主编辑框的上屏时延。

设置页在测试包私有的虚拟显示上运行。自动化操作“用固定样例验证模型”后，读取到了芯片与 NNAPI 的检测说明、固定样例的混合执行设备、DSP 批数和自动模式决定。

- 复用与绑定同一提交的官方骁龙组件。首次获取后按 SHA-256 校验并缓存。测试电脑缺少目录指定的完整 Qwen 权重，单独获取一份，对照目录校验后传入测试包私有目录，后续复测均复用。权重 SHA-256 为 `74a4da8c9fdbcd15bd1f6d01d621410d31c6fc00986f5eb687824e7b93d7a9db`。
- ARM64 独立测试 APK 的 SHA-256 为 `c0e390087c04888732f9caf2d97badee1aae7c1345530bbf55e03e33c9c83510`。
- 首次实机验证发现，优先加载厂商 Binder 库会导致驱动服务会话失败。修正库查找顺序后成功执行。随后发现，首轮 DSP 收尾超过 IPC 容差时，子进程会在上报前退出。分开设置计算截止时间和通信超时后，在原设备、原模型上重跑以下两项，均通过。
- 测试后卸载独立应用和测试运行器，核实临时传输文件已清理。发布版仍为 `org.mywubi`、版本代码 28，默认输入法仍为 `org.mywubi/.MyWubiService`，发布版安装更新时间与测试前一致。

```sh
adb shell am instrument -w -r -e class org.mywubi.HexagonPredictionTest,org.mywubi.HexagonSettingsTest org.mywubi.hexagontest.test/androidx.test.runner.AndroidJUnitRunner
```
