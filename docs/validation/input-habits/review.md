# 日常输入习惯与自定义标点审核记录

审核范围为 `986ef86..153c221` 的四项实现，需求依据是 [ROADMAP.md 的 IH-01 至 IH-04](../../../ROADMAP.md#日常输入习惯与自定义标点)。两个角度独立审核，下面按原问题记录处理结果。首次修正见 `15c87a8`，后续实测见[验收记录](README.md)。

## Standards

### 项目约定

1. `AGENTS.md` 的 Git 提交规范要求正文为英文或中英混排。`ec6dca4` 与 `153c221` 的正文只有中文。保留本地提交历史，后续提交按约定撰写。
2. `AGENTS.md` §3.3 要求有 Ctrl、Alt、Win 的组合键直接放行。`windows/im_engine/src/text_service.rs` 在普通按键过滤之前识别设定的 Ctrl + Shift + Space 或 Ctrl + Shift + F12。这是显式改键的例外，处理顺序沿用快速造词。默认只识别 Shift + Space，没有放宽 Alt 或 Win。已在真实编辑框核对 Ctrl + A，也验证了两种带 Ctrl 的改键。

### 可维护性建议

3. `state_machine.rs`、`expression_query.rs`、`temporary_input.rs` 和 `session.rs` 多处重复匹配 Char、ShiftLetter、Symbol、Punctuation，其中一处没有列出 ShiftLetter。已统一通过 `InputEvent::printable` 读取可打印字符。
4. `core_engine/src/config.rs` 与 `windows/settings/src/panels/basic.rs` 分别判断全半角与快速造词的快捷键冲突。已提取 `Hotkey::width_conflicts_with_quick_word`，两处使用相同规则。
5. Android 的 `Keyboard.kt` 重复构造文字输入事件，`PunctuationEditor.kt` 重复判断输入有效性。已统一按键意图与标点校验。实测另发现编辑列表未按内容比较，已改用列表内容判断是否需要保存。

## Spec

### 尚需补齐

1. IH-04 要求“确定保存和取消”。早期两端的确定动作只更新设置草稿。现在点“确定并保存”立即写盘，有其他修改时显示“确定并保存全部更改”。取消丢弃当前标点草稿。两端均已从保存的配置重读核对。
2. IH-01 要求“比较 `` `beijin `` 和 `` `1beijin `` 的编码及候选顺序”。初版测试以 `ni'hao` 代替指定样例。补充了实际五笔 86 和拼音码表的 TSF 验收，两个入口均得到 `beijin` 和相同候选，完整拼音可选出“北京”。

### 行为问题

3. IH-04 要求“保留原始按键”及“旧配置缺少映射时沿用现有标点行为”。Android 网址输入框的斜杠和点可能被当作中文标点，长按 M 的原始斜杠也受影响。修正了文字输入意图和自定义标点判断，补充布局单测，在真实网址框核对 `/.`。
4. IH-03 要求“支持改键和冲突检查”。Ctrl + Shift + F12 可能由 TSF 保留键回调接管，初版只处理普通按键。两条路径现使用同一设置，已用回调测试和沙盒实际按键核对。

### 额外入口

5. IH-03 要求“语言栏显示『半』或『全』，点击也可切换”。另保留右击“中／英”按钮切换宽度的入口，供系统隐藏第二个按钮时使用。已在[使用说明](../../temporary-input.md#切换全半角)中说明。

规范共 5 项，影响最大的是带 Ctrl 的显式改键需要覆盖通用透传规则。需求共 5 项，影响最大的是确认后未写盘，已修正并复测。
