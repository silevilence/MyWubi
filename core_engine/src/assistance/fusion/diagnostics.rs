//! Cross-platform, explicit-sample diagnostics. Never format keyboard requests.
use super::{Filter, Lane, Report, Unavailable};
use std::fmt::Write;

impl Lane {
    pub fn label(self) -> &'static str {
        match self {
            Self::Ngram => "个人词频",
            Self::Neural => "轻量网络",
            Self::General => "通用模型",
            Self::Dictionary => "词典",
        }
    }
}

fn reason(error: Unavailable) -> &'static str {
    match error {
        Unavailable::Capability => "缺少上下文或能力不匹配",
        Unavailable::MissingModel => "模型未就绪",
        Unavailable::Load | Unavailable::UnsupportedModel => "加载失败",
        Unavailable::LowConfidence => "没有候选通过筛选",
        Unavailable::Timeout => "超时，保留已返回结果",
        Unavailable::Empty => "未命中",
        Unavailable::Cancelled => "已取消",
        Unavailable::Stale => "输入位置已改变",
        Unavailable::Uncalibrated => "缺少准入规则",
        Unavailable::Limit => "超出模型限制",
        Unavailable::Inference => "推理失败",
        Unavailable::Protocol
        | Unavailable::Candidates
        | Unavailable::NonFinite
        | Unavailable::Proposals => "返回数据未通过校验",
    }
}
fn filtered(filter: &Filter) -> &'static str {
    match filter {
        Filter::WeakNeural => "轻量网络把握不足",
        Filter::Confidence => "低于最低置信度",
        Filter::Count => "超过数量上限",
        Filter::RightContext => "与光标右侧重复",
    }
}

impl Report {
    /// One text representation for both test pages. Times end at delivery to
    /// the session and include queueing, unlike worker-only inference times.
    pub fn explanation(&self) -> String {
        let mut output = String::new();
        if self.general_skipped {
            output.push_str("个人预测把握较高，已跳过通用模型。\n");
        }
        if self.recent_agreement {
            output.push_str("轻量网络首选与近期连续手动输入一致，已减弱旧词的频次优势。\n");
        }
        if let Some(adjustment) = self.adjustment {
            let _ = writeln!(
                output,
                "两路首选不同。根据个人验证记录，{}得分下调 {:.1}%。",
                adjustment.lane.label(),
                adjustment.discount * 100.
            );
        }
        if self.lanes.iter().any(|b| b.lane != Lane::Dictionary) {
            let _ = writeln!(
                output,
                "等待结果 {:.2} ms（各路用时从本轮开始计算）",
                self.wait_us as f64 / 1000.
            );
        }
        for branch in &self.lanes {
            let lane = branch.lane;
            if lane == Lane::Dictionary && self.lanes.len() > 1 {
                output.push_str("其他来源均无可显示的词，回退词典。\n");
            }
            let _ = write!(
                output,
                "{} · {:.2} ms",
                lane.label(),
                branch.elapsed_us as f64 / 1000.
            );
            if let Some(error) = branch.error {
                let _ = write!(output, " · {}", reason(error));
            }
            output.push('\n');
            let mut entries: Vec<_> = self
                .ranking
                .iter()
                .filter_map(|word| {
                    let entry = word.contributions.iter().find(|c| c.lane == lane)?;
                    Some((entry.position, &word.text, entry.score))
                })
                .collect();
            entries.sort_by_key(|e| e.0);
            for (position, text, score) in entries {
                let _ = writeln!(output, "  {position}. {text}　{:.2} 分", score * 100.);
            }
        }
        output.push_str("最终排名\n");
        if self.visible().next().is_none() {
            output.push_str("无可显示的词\n");
        }
        for word in self
            .visible()
            .chain(self.ranking.iter().filter(|w| w.rank.is_none()))
        {
            let sources = word
                .contributions
                .iter()
                .map(|entry| {
                    if entry.lane == Lane::Neural && entry.score == 0. {
                        "轻量网络把握不足"
                    } else {
                        entry.lane.label()
                    }
                })
                .collect::<Vec<_>>()
                .join(" + ");
            let rank = match (word.rank, &word.filtered) {
                (Some(rank), _) => format!("第 {rank} 名"),
                (_, Some(filter)) => format!("已过滤 · {}", filtered(filter)),
                _ => continue,
            };
            let _ = writeln!(
                output,
                "{rank}　{}　{:.2} 分 · {sources}",
                word.text,
                word.score * 100.
            );
        }
        output.trim_end().to_owned()
    }
}
