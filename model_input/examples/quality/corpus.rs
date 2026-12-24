use super::Result;
use personal_input::{
    api, exchange,
    samples::{self, Sample},
    Change, Context, Event, Evidence, Outcome, Source, FORMAT,
};
use std::path::Path;

pub struct Corpus {
    pub train: Vec<Sample>,
    pub validation: Vec<Sample>,
    pub test: Vec<Sample>,
}

impl Corpus {
    /// Chronological, authored two-column fixtures only. Keep the same future
    /// fifth when reducing the available history to its last ten entries.
    pub fn paired(tsv: &str, sparse: bool) -> Result<Self> {
        let mut events = Vec::new();
        for line in tsv.lines() {
            let (left, target) = line.split_once('\t').ok_or("expected prefix and target")?;
            if left.trim().is_empty() || target.trim().is_empty() || target.contains('\t') {
                return Err("invalid paired sample".into());
            }
            Self::commit(&mut events, left, target);
        }
        let count = events.len();
        let mut train = samples::build(events).kept;
        if count < 5 || train.len() != count {
            return Err("missing or excluded paired samples".into());
        }
        let test = train.split_off(count * 4 / 5);
        if sparse {
            train.drain(..train.len().saturating_sub(10));
        }
        Ok(Self {
            train,
            validation: vec![],
            test,
        })
    }

    /// A second domain held out from calibration. Reuse the checked-in
    /// UD GSDSimp samples and their original one-reference or stop labels.
    pub fn transfer() -> Result<Self> {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("evaluation/generation-holdout.json");
        let data: serde_json::Value = serde_json::from_slice(&std::fs::read(path)?)?;
        let mut corpus = Self::authored()?;
        corpus.validation.clear();
        corpus.test.clear();
        for (index, item) in data["samples"]
            .as_array()
            .ok_or("missing holdout")?
            .iter()
            .enumerate()
        {
            let target = if item["should_stop"] == true {
                ""
            } else {
                item["references"][0].as_str().ok_or("missing reference")?
            };
            corpus.test.push(Sample {
                event: item["id"]
                    .as_str()
                    .ok_or("missing holdout identifier")?
                    .into(),
                sequence: index as u64,
                session: "transfer".into(),
                source: Source::Code,
                time_ms: 0,
                left: item["prefix"].as_str().ok_or("missing prefix")?.into(),
                right: String::new(),
                target: target.into(),
                edit: String::new(),
                weight: 1,
            });
        }
        Ok(corpus)
    }

    pub fn package(path: &Path) -> Result<Self> {
        let bytes = api::read_package(path)?;
        let password = std::env::var("MYWUBI_EVAL_PASSWORD").ok();
        Self::split(exchange::decode(&bytes, password.as_deref())?)
    }

    fn split(events: Vec<Event>) -> Result<Self> {
        let events = samples::chronological(events);
        let commits: Vec<_> = events
            .iter()
            .enumerate()
            .filter_map(|(i, e)| {
                matches!(
                    e.change,
                    Change::Commit {
                        outcome: Outcome::Confirmed,
                        ..
                    }
                )
                .then_some(i)
            })
            .collect();
        if commits.len() < 5 {
            return Err("need at least five confirmed commits".into());
        }
        let a = commits[commits.len() * 3 / 5];
        let b = commits[commits.len() * 4 / 5];
        // A later edit cannot change the information available at an earlier cut.
        let window = |part: &[Event]| samples::build(part.iter().cloned()).kept;
        let train = window(&events[..a]);
        let validation = window(&events[a..b]);
        let test = window(&events[b..]);
        if train.is_empty() || validation.is_empty() || test.is_empty() {
            return Err("empty window after filtering".into());
        }
        Ok(Self {
            train,
            validation,
            test,
        })
    }

    fn commit(events: &mut Vec<Event>, left: &str, target: &str) {
        let sequence = events.len() as u64 + 1;
        let source = "0".repeat(32);
        events.push(Event {
            format: FORMAT,
            id: format!("{source}:{sequence}"),
            source,
            session: "fixture".into(),
            sequence,
            time_ms: sequence * 60_000,
            mode: "main".into(),
            evidence: Evidence::Observed,
            before: Context {
                left: Some(left.into()),
                right: Some(String::new()),
                ..Default::default()
            },
            after: None,
            change: Change::Commit {
                text: target.into(),
                source: Source::Code,
                method: "space".into(),
                outcome: Outcome::Confirmed,
                request: None,
                candidate: None,
            },
            extensions: Default::default(),
        });
    }

    /// A later, separate authored timeline reserved for the fixed policy.
    pub fn holdout() -> Result<Self> {
        let mut events = Vec::new();
        super::holdout::record(|left, target| Self::commit(&mut events, left, target));
        Self::split(events)
    }

    /// Authored engineering fixture. Never substitute these rates for user data.
    pub fn authored() -> Result<Self> {
        let patterns = [
            ("明天去", "图书馆"),
            ("下班回", "实验室"),
            ("请发给", "小组"),
            ("晚上吃", "米饭"),
            ("这个项目", "进度"),
            ("记得提交", "报告"),
            ("周五开", "例会"),
            ("今天的天气", "晴朗"),
            ("我喜欢", "散步"),
            ("早上喝", "牛奶"),
            ("周末去", "公园"),
            ("中午吃", "面条"),
            ("下周去", "图书馆"),
            ("有空回", "实验室"),
            ("明早提交", "报告"),
            ("明天喝", "咖啡"),
            ("工作", "顺利"),
            ("欢迎", "光临"),
            ("请检查", "邮件"),
            ("这个软件", "更新"),
        ];
        let mut events = Vec::new();
        let mut commit = |left: &str, target: &str| Self::commit(&mut events, left, target);
        for round in 0..15 {
            for (i, (left, target)) in patterns.iter().enumerate() {
                let target = match (i, round) {
                    (3, 11..) => "面条",
                    (9, 11..) => "咖啡",
                    _ => target,
                };
                commit(left, target);
            }
        }
        let novel = [
            ("明天去", "图书馆"),
            ("有空回", "实验室"),
            ("记得提交", "报告"),
            ("周五开", "例会"),
            ("下班后去", "图书馆"),
            ("回到", "实验室"),
            ("北京", "市"),
            ("生日", "快乐"),
            ("早上", "好"),
            ("谢谢", "你"),
        ];
        for modifier in [
            "他们",
            "我们",
            "这次",
            "希望",
            "也想",
            "大家",
            "他说明天",
            "同学",
            "她说",
            "经理说",
        ] {
            for (left, target) in &patterns[..8] {
                commit(
                    left,
                    if *left == "晚上吃" {
                        "面条"
                    } else {
                        target
                    },
                );
            }
            commit("我喜欢", "游泳");
            commit("早上喝", "牛奶");
            for (left, target) in novel {
                commit(&format!("{modifier}{left}"), target);
            }
        }
        Self::split(events)
    }
}
