# Android 预测模型与加速器

MyWubi 复用随应用提供的 llama.cpp 和可选的 ONNX Runtime 1.31.1。Android 包支持 arm64-v8a、x86_64，最低 API 26。系统 NNAPI 设备枚举和禁用 NNAPI CPU 的验证需要 API 29。Android 15 起 NNAPI 已弃用，系统仍可能提供厂商驱动。设备类型、驱动和模型图共同决定可用性。[Android NDK](https://developer.android.com/ndk/guides/neuralnetworks) · [ONNX Runtime NNAPI EP](https://onnxruntime.ai/docs/execution-providers/NNAPI-ExecutionProvider.html)

| 任务 | 模型包 | 当前 Android 路径 |
| --- | --- | --- |
| 字符图为召回候选评分 | ONNX、character-step-v1、词表、评分策略 | CPU；声明 NNAPI 的包可验证分图和固定样例 |
| GGUF 续写评分或短词生成 | GGUF、支持的分词器、与权重绑定的相应策略 | 默认 llama.cpp CPU。SM8845 的 ARM64 构建可在「预测 → 预测设备」手动选择骁龙 NPU。显式声明仅 CPU 的包使用 CPU |
| LiteRT / LiteRT-LM | 需要相应的转换模型、编译器及受支持的 SoC 运行组件 | 当前包没有这些权重或运行组件。不能把旧 GGUF 改后缀当作可加载模型。[LiteRT NPU 指南](https://ai.google.dev/edge/litert/next/npu) |

制作模型包时可用 `package_model.py --android-provider nnapi --quantization fp32` 声明 ONNX 导出；CPU 包使用 `--android-provider cpu` 及实际量化格式。该选项与原有 backend、adapter、capabilities、files[].sha256 一起描述模型。旧包继续使用 CPU。ONNX Runtime 采用 MIT 许可，原包的第三方声明随应用分发。厂商系统驱动由手机提供，应用不再分发一份。模型沿用各自许可。

固定样例使用与输入法相同的词典召回和模型准入策略。节点记录来自开启 NNAPI 并禁用其 CPU 回退的 ONNX 会话。仅有 CPU 节点时报 CPU；NNAPI 节点还要与系统设备类型交叉核对。如果后端也能选择 GPU 或其他未知类型，就不能确定物理执行设备。分布在已确认加速器与 CPU 的节点报告为混合执行。样例诊断只包含固定前文对应的输出与计时。

SM8845 的 GGUF 验证通过随 ARM64 安装包分发的 Hexagon v81 后端访问高通驱动，独立于 NNAPI 和可选的 ONNX Runtime。应用在子进程中使用与 CPU 相同的 GGUF、分词器和出词策略。只有收到 DSP 完成运算的记录才显示“CPU + Hexagon NPU”。驱动拒绝访问、模型加载失败或没有收到执行记录时，设置页显示原因。构建复用与 Rust 绑定同一提交的 [llama.cpp b11429](https://github.com/ggml-org/llama.cpp/releases/tag/b11429)，校验下载摘要后缓存。

一加 Ace 6T 上的 Qwen Q4_K_M 在五轮成功预测中给出了相同的词，CPU 的耗时更短，自动模式保留 CPU。[PLR110 验收记录](validation/android-npu-plr110.md)

开启「上屏后显示字词预测」，选择模型和设备后保存。手动选择 Hexagon 会在键盘预测时尝试使用 DSP，即使自动模式的速度对照未通过。驱动加载或推理失败时会回退 CPU，可在「预测设备」下查看最近一次键盘预测。点击「使用 Qwen 试用设置」并保存，会开启预测和提前加载，将候选上限设为 1，并把最长等待调至 1000 毫秒。在普通文本框用主码表选词上屏，稍停，等候选栏显示续接词；继续打码、移动光标或超时会放弃这次预测。

“自动”先用 CPU。ONNX 验证要求全部节点可归到 NPU。Hexagon 验证要求每一轮成功预测都有 DSP 运算记录。两条路径均要求六轮固定前文产出与 CPU 顺序相同的非空候选，且中位和最慢一轮均比 CPU 缩短超过 15%，才允许该组合用于日常预测。六轮计时包括候选准入。实际输入到屏幕出词的时延需在宿主编辑框中另测。系统、运行库、模型、策略或预算变化后需要重新验证。驱动失败或连续两次超时会暂停该组合。仅 CPU 模式直接使用 CPU 适配器。
