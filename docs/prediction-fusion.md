# 上屏后的预测评测

`prediction_quality` 只回放确认上屏后的续写。默认用仓库自编的 500 次合成提交，不读日常输入库。以下命令在仓库根目录执行，依赖、码表和模型均可离线复用。

```powershell
cargo test --offline --locked -p model_input --example prediction_quality
cargo build --offline --locked --release -p model_input --example prediction_quality --features llama-cpp-2
$run = 'target/release/examples/prediction_quality.exe'
& $run dictionary tables/wubi86.dict - - 200
& $run baseline tables/wubi86.dict '本地模型库/qwen25-words--q4km-v1' - 200
```

参数依次为方案、码表、已安装的本地模型包目录、获准用于本机学习的导出包、毫秒时限。模型目录传 `-` 表示不用通用模型，这时可省去构建参数 `--features llama-cpp-2`。导出包传 `-` 使用合成样本。加密包的口令只从 `MYWUBI_EVAL_PASSWORD` 读取。程序只输出汇总 JSON，样本文本与学到的内容不写入报告。

## 对照方法

- 用事件时间和来源内序号排序，在确认提交数的 60%、80% 处切开。各窗口只使用当时能观察到的撤销和纠错。训练使用第一段，验证用第二段，独立测试用最后一段。调参不使用测试标签。
- `baseline` 复现原 Android 策略。通用模型与个人后缀索引同时工作，个人命中时用词典名次辅助排序，取消等待通用模型。否则等通用模型，未命中或超时回退词典。`dictionary` 只查词典。
- 按训练期相同左右文的最后一次提交区分重复表达、目标变更和新语境。另取最近至多 10 条训练样本，在个人模型未达到 20 条训练门槛时回放相同输入，记为 `sparse`，不并入 `all`。
- 命中以完整上屏文本相等为准。首选命中率、前三命中率、覆盖率、误报率和超时率的分母都是对应组的全部样本。误报指已显示但前三均未命中。无样本时比率为 null。
- 延迟从发起词典召回开始，到首批可选候选确定为止，只统计实际有候选的请求。以微秒报告最近秩 P50、P95，未展示时不记零。时限包括等待模型，允许超时后回退词典。预热单列。这里不含键盘绘制或编辑框写入时间。
- 各方案用单独进程运行，`peak_bytes` 是进程工作集峰值，包含词典、训练及模型。Windows 使用进程内存计数器，Linux 读取 VmHWM，无法取得时为 null。

合成样本刻意包含重复短语、近期习惯变化和未见前缀。结果用于复测机制，不能代表真实用户命中率。
